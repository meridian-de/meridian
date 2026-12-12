//! Groups drawn on their own first: what is in one drawn into a texture,
//! or into tiles where the group is only cut to its clip, kept from frame
//! to frame and drawn again only where it changes, then
//! cut to the group's rounded clip, blurred and colored by its filter,
//! casting its shadows, and faded as one picture.

use std::{
    collections::hash_map::Entry,
    rc::Rc,
    time::{Duration, Instant},
};

use drm_fourcc::DrmFourcc;
use foldhash::{HashMap, HashSet};
use meridian_canvas::NodeId;
use meridian_vulkan::{Renderer, Texture, VulkanError};

use crate::{
    OutputElement,
    geometry::{Buffer, Physical, Point, Rectangle, Size, Transform},
    glass::grown,
    gpu::{
        self,
        programs::{
            filtered, filtered_light, gaussian, gaussian_first, halved, halved_first, symbolic,
        },
    },
    rounded::{Radii, faded},
    scene::{self, Content, Draw, Element, History, Id, Input, Sampled, Tracker},
    target::Target,
    text::Hinting,
};

const MAX_DEVIATION: f64 = 8.0;

// Caps blur downsampling levels so `1_i32 << halvings` and blur pyramid
// dimensions stay bounded under scaled deviations.
const MAX_HALVINGS: u32 = 10;

// Largest physical blur deviation handled by the pyramid without exceeding
// `MAX_DEVIATION` texels at `MAX_HALVINGS`.
pub(super) const MAX_BLUR_DEVIATION: f64 = MAX_DEVIATION * (1_u32 << MAX_HALVINGS) as f64;

/// Deviations past which a blur leaves less than a byte of alpha.
const REACH: f64 = 4.0;
const TILE: i32 = 512;
// Half-tile overdraw margin avoids thrashing on short scroll reversals while
// evicting off-viewport tiles promptly during sustained scrolling.
const TILE_MARGIN: i32 = TILE / 2;
// Caps inactive group layers kept per canvas so scrolling past nested clipped
// cards or hidden views bounds VRAM instead of growing until the idle TTL.
pub(super) const MAX_INACTIVE_LAYER_BYTES: u64 = 8 << 20;

/// What a group does to its picture, in output pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// The rounded rectangle it is cut to.
    pub clip: Option<(Rectangle<f64, Physical>, Radii)>,
    /// The deviation of its blur, across and down.
    pub blur: (f64, f64),
    pub brightness: f32,
    pub saturation: f32,
    /// Topmost first.
    pub shadows: Vec<Cast>,
    /// How far in from its clip's left, right, top and bottom what reaches
    /// past them fades out.
    pub fade: [f32; 4],
    pub opacity: f32,
}

impl Look {
    #[expect(
        clippy::float_cmp,
        reason = "1 is exactly what leaves a colour as it is; anything else changes it"
    )]
    pub fn colored(&self) -> bool {
        self.brightness != 1.0 || self.saturation != 1.0
    }

    /// Whether it does nothing to the picture but fade it.
    pub fn plain(&self) -> bool {
        self.clip.is_none() && !self.blurred() && !self.colored() && self.shadows.is_empty()
    }

    /// Whether it only cuts and fades what is in it, which its picture's
    /// tiles can each do as they are drawn.
    pub fn cut_only(&self) -> bool {
        self.clip.is_some() && !self.blurred() && !self.colored() && self.shadows.is_empty()
    }

    fn blurred(&self) -> bool {
        self.blur.0 > 0.0 || self.blur.1 > 0.0
    }

    /// How far past what is drawn its blur and shadows may show, in whole
    /// pixels.
    pub fn spill(&self) -> i32 {
        (self.reach().ceil() as i32)
            .saturating_add(self.moved().ceil() as i32)
            .min(i32::MAX / 4)
    }

    fn reach(&self) -> f64 {
        self.shadows
            .iter()
            .map(|shadow| {
                let (x, y) = shadow.through(self.blur);
                REACH * clamped_deviation(x.max(y))
            })
            .fold(
                REACH * clamped_deviation(self.blur.0.max(self.blur.1)),
                f64::max,
            )
    }

    fn moved(&self) -> f64 {
        self.shadows
            .iter()
            .map(|shadow| shadow.offset.0.abs().max(shadow.offset.1.abs()))
            .fold(0.0, f64::max)
    }

    fn halvings(&self) -> u32 {
        self.shadows
            .iter()
            .map(|shadow| {
                let (x, y) = shadow.through(self.blur);
                halvings(x.max(y))
            })
            .fold(halvings(self.blur.0.max(self.blur.1)), u32::max)
    }

    fn passes(&self) -> Self {
        Self {
            opacity: 1.0,
            ..self.clone()
        }
    }
}

/// A shadow cast by a group's picture: its shape moved, blurred and
/// colored.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cast {
    pub offset: (f64, f64),
    pub deviation: (f64, f64),
    /// Premultiplied.
    pub color: [f32; 4],
}

impl Cast {
    fn through(&self, blur: (f64, f64)) -> (f64, f64) {
        (
            self.deviation.0.hypot(blur.0),
            self.deviation.1.hypot(blur.1),
        )
    }
}

#[derive(Debug)]
struct RunLayer {
    run: usize,
    layer: Layer,
    used: Instant,
    frame: u64,
}

/// The pictures of a canvas' groups, by node and run, and when each was
/// last drawn through. A group with glass in it is pictured in runs, what
/// is under each pane apart from what is over it.
#[derive(Debug, Default)]
pub struct Layers {
    by_node: HashMap<NodeId, Vec<RunLayer>>,
    frame: u64,
}

impl Layers {
    pub(super) fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    pub(super) fn get(&self, id: NodeId, run: usize) -> Option<&Layer> {
        self.by_node
            .get(&id)?
            .iter()
            .find(|entry| entry.run == run)
            .map(|entry| &entry.layer)
    }

    /// The picture of run `run` of the group `id`, drawn through `now`.
    pub fn of(&mut self, id: NodeId, run: usize, now: Instant) -> &mut Layer {
        let frame = self.frame;
        let runs = self.by_node.entry(id).or_default();
        let pos = if let Some(pos) = runs.iter().position(|entry| entry.run == run) {
            pos
        } else {
            runs.push(RunLayer {
                run,
                layer: Layer::default(),
                used: now,
                frame,
            });
            runs.len() - 1
        };
        let entry = &mut runs[pos];
        entry.used = now;
        entry.frame = frame;
        &mut entry.layer
    }

    pub(super) fn remove_node(&mut self, id: NodeId) {
        self.by_node.remove(&id);
    }

    /// When the first picture not drawn through since is let go of, kept
    /// `kept_for` after it last was.
    pub fn until(&self, kept_for: Duration) -> Option<Instant> {
        self.by_node
            .values()
            .flatten()
            .map(|entry| entry.used + kept_for)
            .min()
    }

    /// Lets go of the pictures not drawn through for `kept_for`, of
    /// groups that may draw through them again soon, as a card opened
    /// again does.
    pub fn let_go(&mut self, now: Instant, kept_for: Duration) {
        self.by_node.retain(|_, runs| {
            runs.retain(|entry| now.saturating_duration_since(entry.used) < kept_for);
            !runs.is_empty()
        });
    }

    pub(super) fn evict_inactive(&mut self, now: Instant, kept_for: Duration, max_bytes: u64) {
        self.let_go(now, kept_for);
        let frame = self.frame;
        let mut inactive: Vec<(Instant, NodeId, usize, u64)> = self
            .by_node
            .iter()
            .flat_map(|(&id, runs)| {
                runs.iter()
                    .filter(move |entry| entry.frame != frame)
                    .map(move |entry| (entry.used, id, entry.run, entry.layer.bytes()))
            })
            .collect();
        let mut inactive_bytes = inactive
            .iter()
            .map(|&(_, _, _, bytes)| bytes)
            .fold(0u64, u64::saturating_add);
        if inactive_bytes <= max_bytes {
            return;
        }
        inactive.sort_by_key(|&(used, id, run, _)| (used, id.0, run));
        for (_, id, run, bytes) in inactive {
            if inactive_bytes <= max_bytes {
                break;
            }
            self.remove_run(id, run);
            inactive_bytes = inactive_bytes.saturating_sub(bytes);
        }
    }

    fn remove_run(&mut self, id: NodeId, run: usize) {
        let Some(runs) = self.by_node.get_mut(&id) else {
            return;
        };
        runs.retain(|entry| entry.run != run);
        if runs.is_empty() {
            self.by_node.remove(&id);
        }
    }

    pub(super) fn active_keys(&self) -> Vec<(NodeId, usize)> {
        let frame = self.frame;
        self.by_node
            .iter()
            .flat_map(|(&id, runs)| {
                runs.iter()
                    .filter(move |entry| entry.frame == frame)
                    .map(move |entry| (id, entry.run))
            })
            .collect()
    }

    pub(super) fn touch_active(
        &mut self,
        active: &[(NodeId, usize)],
        now: Instant,
        kept_for: Duration,
        max_inactive_bytes: u64,
    ) {
        self.begin_frame();
        let frame = self.frame;
        for &(id, run) in active {
            if let Some(runs) = self.by_node.get_mut(&id)
                && let Some(entry) = runs.iter_mut().find(|entry| entry.run == run)
            {
                entry.used = now;
                entry.frame = frame;
            }
        }
        self.evict_inactive(now, kept_for, max_inactive_bytes);
    }
}

/// One group's picture, and what is made of it.
#[derive(Debug, Default)]
pub struct Layer {
    ids: Ids,
    drawn: Option<Drawn>,
    passes: Option<Passes>,
    flat: Option<Flat>,
    tiles: HashMap<(i32, i32), Tile>,
    kept: Option<(Source, [f32; 4])>,
    /// The tiles found to hold nothing, since it was kept.
    empty: HashSet<(i32, i32)>,
}

/// What a group's tiles are drawn from, but for where it is: tiles drawn
/// from the same hold the same, moved with it by whole pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Source {
    /// The tree's mark on the group, for it and all in it.
    pub changed: u64,
    /// How many times the fonts and images, and the icons, had changed.
    pub resources: u64,
    pub icons: u64,
    pub hinting: Hinting,
    /// Its scale on the output, across and down.
    pub scale: (f64, f64),
    /// Where the canvas starts within an output pixel.
    pub within_pixel: (f64, f64),
    pub target: Target,
    pub display: bool,
    /// Whether corners were circular arcs.
    pub simple_corners: bool,
}

#[derive(Debug)]
struct Tile {
    id: Id,
    drawn: Drawn,
}

#[derive(Debug, Default)]
struct Ids {
    picture: Id,
    flat: Id,
    shadows: Vec<Id>,
}

#[derive(Debug)]
struct Drawn {
    texture: Texture,
    tracker: Tracker<Texture>,
    kept: bool,
    simple_corners: bool,
    history: Rc<History>,
}

impl Drawn {
    fn new(
        renderer: &mut Renderer,
        size: Size<i32, Physical>,
        what: &'static str,
    ) -> Result<Self, VulkanError> {
        Ok(Self {
            texture: gpu::texture(renderer, what, (size.w, size.h))?,
            tracker: Tracker::default(),
            kept: false,
            simple_corners: renderer.simple_corners,
            history: Rc::new(History::default()),
        })
    }

    fn size(&self) -> Size<i32, Physical> {
        let (width, height) = self.texture.size();
        Size::from((width.cast_signed(), height.cast_signed()))
    }

    fn update(
        &mut self,
        renderer: &mut Renderer,
        elements: Vec<OutputElement>,
    ) -> Result<bool, VulkanError> {
        let size = self.size();
        if self.simple_corners != renderer.simple_corners {
            self.tracker.reset();
            self.kept = false;
            self.simple_corners = renderer.simple_corners;
        }
        let age = usize::from(self.kept);
        self.kept = false;
        let drawn = self.tracker.frame(elements, size, age, [0.0; 4]);
        if drawn.is_empty() {
            self.kept = true;
            return Ok(false);
        }
        let mut frame = renderer.frame(&self.texture, self.texture.size())?;
        scene::draw(&mut frame, &drawn, size, Transform::Normal, [0.0; 4])?;
        frame.finish()?;
        self.kept = true;
        self.history.changed(
            drawn
                .damage
                .iter()
                .map(|rect| {
                    Rectangle::new(
                        (rect.loc.x, rect.loc.y).into(),
                        (rect.size.w, rect.size.h).into(),
                    )
                })
                .collect(),
        );
        Ok(true)
    }
}

#[derive(Debug)]
struct Passes {
    look: Look,
    size: Size<i32, Physical>,
    simple_corners: bool,
    cut: Option<Texture>,
    blur: Option<Blur>,
    shadows: Vec<Option<Blur>>,
    history: Rc<History>,
}

#[derive(Debug)]
struct Flat {
    texture: Texture,
    history: Rc<History>,
}

#[derive(Debug)]
struct Blur {
    halves: Vec<Texture>,
    across: Texture,
    done: Texture,
}

impl Blur {
    fn bytes(&self) -> u64 {
        self.halves
            .iter()
            .map(Texture::bytes)
            .fold(0u64, u64::saturating_add)
            .saturating_add(self.across.bytes())
            .saturating_add(self.done.bytes())
    }
}

impl Passes {
    fn bytes(&self) -> u64 {
        let cut = self.cut.as_ref().map_or(0, Texture::bytes);
        let blur = self.blur.as_ref().map_or(0, Blur::bytes);
        let shadows = self
            .shadows
            .iter()
            .flatten()
            .map(Blur::bytes)
            .fold(0u64, u64::saturating_add);
        cut.saturating_add(blur).saturating_add(shadows)
    }
}

fn clamped_deviation(deviation: f64) -> f64 {
    if deviation.is_nan() || deviation <= 0.0 {
        0.0
    } else {
        deviation.min(MAX_BLUR_DEVIATION)
    }
}

fn halvings(deviation: f64) -> u32 {
    let deviation = clamped_deviation(deviation);
    let mut halvings = 0;
    while halvings < MAX_HALVINGS && deviation / f64::from(1_u32 << halvings) > MAX_DEVIATION {
        halvings += 1;
    }
    halvings
}

fn left(deviation: f64, halvings: u32) -> f64 {
    let texel = f64::from(1_u32 << halvings.min(MAX_HALVINGS));
    let halved = (texel * texel - 1.0) / 12.0;
    let doubled = if halvings > 0 {
        texel * texel / 6.0
    } else {
        0.0
    };
    ((deviation * deviation - halved - doubled).max(0.0)).sqrt() / texel
}

fn light(renderer: &mut Renderer, size: Size<i32, Physical>) -> Result<Texture, VulkanError> {
    // Half floats: light needs more than a byte to keep dark tones apart,
    // and a soft shadow's alpha bands in eight bits.
    gpu::texture_of(
        renderer,
        "group blur",
        DrmFourcc::Abgr16161616f,
        (size.w, size.h),
    )
}

impl Blur {
    fn new(
        renderer: &mut Renderer,
        size: Size<i32, Physical>,
        halvings: u32,
    ) -> Result<Self, VulkanError> {
        let sized = |level: u32| Size::from((size.w >> level, size.h >> level));
        let halves = (1..=halvings)
            .map(|level| light(renderer, sized(level)))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            halves,
            across: light(renderer, sized(halvings))?,
            done: light(renderer, sized(halvings))?,
        })
    }

    fn run(
        &self,
        renderer: &mut Renderer,
        picture: &Texture,
        deviation: (f64, f64),
    ) -> Result<(), VulkanError> {
        let halvings = self.halves.len() as u32;
        let mut from = picture;
        for (index, half) in self.halves.iter().enumerate() {
            if index == 0 {
                scene::pass(renderer, &halved_first::SHADER, &(), Some(from), half)?;
            } else {
                scene::pass(renderer, &halved::SHADER, &(), Some(from), half)?;
            }
            from = half;
        }
        let (width, height) = from.size();
        let texel = [1.0 / width as f32, 1.0 / height as f32];
        // A deviation of nothing is a pass that takes each texel as it is.
        let across = left(clamped_deviation(deviation.0), halvings).max(1e-3) as f32;
        let down = left(clamped_deviation(deviation.1), halvings).max(1e-3) as f32;
        if halvings == 0 {
            scene::pass(
                renderer,
                &gaussian_first::SHADER,
                &gaussian::Params {
                    texel,
                    axis: [1.0, 0.0],
                    deviation: across,
                },
                Some(from),
                &self.across,
            )?;
        } else {
            scene::pass(
                renderer,
                &gaussian::SHADER,
                &gaussian::Params {
                    texel,
                    axis: [1.0, 0.0],
                    deviation: across,
                },
                Some(from),
                &self.across,
            )?;
        }
        scene::pass(
            renderer,
            &gaussian::SHADER,
            &gaussian::Params {
                texel,
                axis: [0.0, 1.0],
                deviation: down,
            },
            Some(&self.across),
            &self.done,
        )?;
        Ok(())
    }
}

fn sampled(texture: &Texture, history: &Rc<History>, shift: (f64, f64)) -> Sampled<Texture> {
    let (width, height) = texture.size();
    Sampled {
        image: texture.clone(),
        src: Rectangle::new(
            (-shift.0, -shift.1).into(),
            (f64::from(width), f64::from(height)).into(),
        ),
        transform: Transform::Normal,
        content: Some(Content::of(history)),
    }
}

impl Layer {
    pub(super) fn bytes(&self) -> u64 {
        let drawn = self.drawn.as_ref().map_or(0, |d| d.texture.bytes());
        let passes = self.passes.as_ref().map_or(0, Passes::bytes);
        let flat = self.flat.as_ref().map_or(0, |f| f.texture.bytes());
        let tiles = self
            .tiles
            .values()
            .map(|tile| tile.drawn.texture.bytes())
            .fold(0u64, u64::saturating_add);
        drawn
            .saturating_add(passes)
            .saturating_add(flat)
            .saturating_add(tiles)
    }

    /// The group's elements, topmost first, from what is in it, topmost
    /// first: drawn into its picture, and what its look makes of it, over
    /// only what of the output may show within `bounds`; in one picture
    /// drawn whole when `whole`, for it to be scaled. Its picture is held
    /// for `what`.
    ///
    /// # Errors
    /// When the GPU has no memory for what it draws into, or fails.
    pub fn elements(
        &mut self,
        renderer: &mut Renderer,
        inner: Vec<OutputElement>,
        look: &Look,
        (bounds, whole): (Rectangle<i32, Physical>, bool),
        what: &'static str,
    ) -> Result<Vec<OutputElement>, VulkanError> {
        self.tiles.clear();
        self.kept = None;
        self.empty.clear();
        let Some(area) = area(&inner, look, bounds) else {
            *self = Self {
                ids: std::mem::take(&mut self.ids),
                ..Self::default()
            };
            return Ok(Vec::new());
        };
        let drawn = match &mut self.drawn {
            Some(drawn) if drawn.size() == area.size => drawn,
            unfit => unfit.insert(Drawn::new(renderer, area.size, what)?),
        };
        let offset = Point::from((-area.loc.x, -area.loc.y));
        let moved = inner
            .into_iter()
            .map(|element| element.moved(offset))
            .collect();
        let mut changed = drawn.update(renderer, moved)?;
        if look.plain() {
            self.passes = None;
        } else {
            let stale = self.passes.as_ref().is_none_or(|passes| {
                passes.look != look.passes()
                    || passes.size != area.size
                    || passes.simple_corners != renderer.simple_corners
            });
            if stale {
                self.passes = Some(Passes::new(renderer, look, area.size)?);
            }
            if let Some(passes) = &mut self.passes
                && (changed || stale)
            {
                passes.run(renderer, &drawn.texture, area)?;
                changed = true;
            }
        }
        self.ids.shadows.resize_with(look.shadows.len(), Id::new);
        let passes = self.passes.as_ref();
        let mut elements = vec![picture(self.ids.picture, passes, drawn, look, area)];
        if let Some(passes) = passes {
            elements.extend(shadows(&self.ids.shadows, passes, drawn, look, area));
        }
        let plain = elements.len() == 1 && matches!(elements[0].draw, Draw::Texture(_));
        if look.opacity >= 1.0 && (!whole || plain) {
            self.flat = None;
            return Ok(elements);
        }
        if elements.len() == 1 && (!whole || plain) {
            self.flat = None;
            elements[0].alpha = look.opacity;
            return Ok(elements);
        }
        self.flatten(renderer, elements, look.opacity, changed)
    }

    /// The group's elements, topmost first, from what is in it, topmost
    /// first, for a group its look only cuts and fades: its picture in
    /// tiles laid from `origin`, which moves with what is in it, those that
    /// show within `bounds` drawn where they changed and shown cut to the
    /// clip. What is in it comes uncut by the clip, so that a tile holds
    /// the same while it moves past the clip's edges. Those near enough to
    /// come into sight again are kept.
    ///
    /// Drawn `from` what [`Layer::kept_from`] kept them from, the tiles
    /// drawn are shown as they are and `inner` need hold only what is in
    /// those [`Layer::missing`]; from anything else, all that show are
    /// drawn, and with no source they are drawn again every time.
    ///
    /// # Errors
    /// When the GPU has no memory for what it draws into, or fails.
    pub fn tiled(
        &mut self,
        renderer: &mut Renderer,
        inner: &[OutputElement],
        look: &Look,
        (origin, bounds): (Point<i32, Physical>, Rectangle<i32, Physical>),
        from: Option<Source>,
    ) -> Result<Vec<OutputElement>, VulkanError> {
        self.drawn = None;
        self.passes = None;
        self.flat = None;
        let Some((shape, _)) = look.clip else {
            self.tiles.clear();
            return Ok(Vec::new());
        };
        let cut = whole_pixels(shape);
        let grid = Grid { origin, cut };
        let same = from.is_some() && self.kept.is_some_and(|(kept, _)| Some(kept) == from);
        if !same {
            self.kept = from.map(|from| (from, look.fade));
            self.empty.clear();
        }
        let Some(seen) = cut.intersection(bounds) else {
            let near = grown(bounds, TILE_MARGIN);
            self.tiles.retain(|&at, tile| {
                grid.tile(at).is_some_and(|rect| {
                    rect.overlaps(cut) && rect.overlaps(near) && tile.drawn.size() == rect.size
                })
            });
            if self.tiles.is_empty() {
                self.empty.clear();
            }
            return Ok(Vec::new());
        };
        let near = grown(seen, TILE_MARGIN);
        let (first, last) = grid.over(seen);
        let showing = |(across, down): (i32, i32)| {
            (first.0..=last.0).contains(&across) && (first.1..=last.1).contains(&down)
        };
        // Drawn from something else, those out of sight hold what is no
        // longer so.
        let fresh = from.is_some() && !same;
        self.tiles.retain(|&at, tile| {
            (!fresh || showing(at))
                && grid
                    .tile(at)
                    .is_some_and(|rect| rect.overlaps(near) && tile.drawn.size() == rect.size)
        });
        let mut elements = Vec::new();
        for down in first.1..=last.1 {
            for across in first.0..=last.0 {
                let Some(rect) = grid.tile((across, down)) else {
                    continue;
                };
                if same && self.empty.contains(&(across, down)) {
                    continue;
                }
                let drawn = same
                    && self
                        .tiles
                        .get(&(across, down))
                        .is_some_and(|tile| tile.drawn.size() == rect.size);
                if drawn {
                    let tile = &self.tiles[&(across, down)];
                    elements.extend(shown_tile(tile, rect, seen, look));
                    continue;
                }
                let offset = Point::from((-rect.loc.x, -rect.loc.y));
                // Each cut by only what of its clip crosses the tile, for
                // the tile to be the same while edges away from it move.
                let within: Vec<_> = inner
                    .iter()
                    .filter(|element| element.area().is_some_and(|area| area.overlaps(rect)))
                    .map(|element| element.clone().clipped(rect).moved(offset))
                    .collect();
                if within.is_empty() {
                    self.tiles.remove(&(across, down));
                    if self.kept.is_some() {
                        self.empty.insert((across, down));
                    }
                    continue;
                }
                let tile = match self.tiles.entry((across, down)) {
                    Entry::Occupied(kept) if kept.get().drawn.size() == rect.size => {
                        kept.into_mut()
                    }
                    Entry::Occupied(mut unfit) => {
                        unfit.insert(Tile {
                            id: Id::new(),
                            drawn: Drawn::new(renderer, rect.size, "group tile")?,
                        });
                        unfit.into_mut()
                    }
                    Entry::Vacant(vacant) => vacant.insert(Tile {
                        id: Id::new(),
                        drawn: Drawn::new(renderer, rect.size, "group tile")?,
                    }),
                };
                tile.drawn.update(renderer, within)?;
                elements.extend(shown_tile(tile, rect, seen, look));
            }
        }
        Ok(elements)
    }

    /// How its clip faded what is in it when its tiles were drawn `from`
    /// that, which they still hold; none when they were not.
    pub fn kept_from(&self, from: &Source) -> Option<[f32; 4]> {
        self.kept
            .filter(|(kept, _)| kept == from)
            .map(|(_, fade)| fade)
    }

    /// The tiles of a group cut to `cut`, laid from `origin`, that show
    /// within `bounds` and are neither drawn nor known to hold nothing.
    pub fn missing(
        &self,
        origin: Point<i32, Physical>,
        cut: Rectangle<i32, Physical>,
        bounds: Rectangle<i32, Physical>,
    ) -> Vec<Rectangle<i32, Physical>> {
        let grid = Grid { origin, cut };
        let Some(seen) = cut.intersection(bounds) else {
            return Vec::new();
        };
        let (first, last) = grid.over(seen);
        (first.1..=last.1)
            .flat_map(|down| (first.0..=last.0).map(move |across| (across, down)))
            .filter(|at| !self.empty.contains(at))
            .filter_map(|at| {
                let rect = grid.tile(at)?;
                let drawn = self
                    .tiles
                    .get(&at)
                    .is_some_and(|tile| tile.drawn.size() == rect.size);
                (!drawn).then_some(rect)
            })
            .collect()
    }

    fn flatten(
        &mut self,
        renderer: &mut Renderer,
        elements: Vec<OutputElement>,
        opacity: f32,
        changed: bool,
    ) -> Result<Vec<OutputElement>, VulkanError> {
        let Some(whole) = elements
            .iter()
            .map(|element| element.geometry)
            .reduce(Rectangle::merge)
        else {
            return Ok(Vec::new());
        };
        let size = (whole.size.w, whole.size.h);
        let fits = self.flat.as_ref().is_some_and(|flat| {
            let (width, height) = flat.texture.size();
            (width.cast_signed(), height.cast_signed()) == size
        });
        if !fits {
            self.flat = Some(Flat {
                texture: gpu::texture(renderer, "group faded whole", size)?,
                history: Rc::new(History::default()),
            });
        }
        let Some(flat) = &self.flat else {
            return Ok(Vec::new());
        };
        if changed || !fits {
            let offset = Point::from((-whole.loc.x, -whole.loc.y));
            let moved = elements
                .into_iter()
                .map(|element| element.moved(offset))
                .collect();
            scene::draw_into(
                renderer,
                &flat.texture,
                moved,
                whole.size,
                Transform::Normal,
                [0.0; 4],
            )?;
            flat.history
                .changed(vec![Rectangle::from_size(Size::from(size))]);
        }
        let mut element = Element::new(
            self.ids.flat,
            whole,
            Draw::Texture(sampled(&flat.texture, &flat.history, (0.0, 0.0))),
        );
        element.alpha = opacity;
        Ok(vec![element])
    }
}

/// A tile over `rect` as it shows: faded and cut by only what of the clip
/// crosses it, so that it is the same while edges of the clip away from it
/// move.
fn shown_tile(
    tile: &Tile,
    rect: Rectangle<i32, Physical>,
    seen: Rectangle<i32, Physical>,
    look: &Look,
) -> Option<OutputElement> {
    let sampled = sampled(&tile.drawn.texture, &tile.drawn.history, (0.0, 0.0));
    let mut element = Element::new(
        tile.id,
        rect,
        faded(sampled, rect, look.clip, look.fade, None),
    );
    element.alpha = look.opacity;
    Some(element.clipped(seen.intersection(rect)?))
}

fn whole_pixels(shape: Rectangle<f64, Physical>) -> Rectangle<i32, Physical> {
    let loc = shape.loc.to_i32_round();
    let end = (shape.loc + shape.size).to_i32_round();
    Rectangle::new(loc, (end - loc).to_size())
}

struct Grid {
    origin: Point<i32, Physical>,
    cut: Rectangle<i32, Physical>,
}

/// What the tiles of a picture laid from `origin` over the clip `cut`
/// that show within `bounds` cover; none where nothing of it shows.
pub fn tiles_cover(
    origin: Point<i32, Physical>,
    cut: Rectangle<i32, Physical>,
    bounds: Rectangle<i32, Physical>,
) -> Option<Rectangle<i32, Physical>> {
    let grid = Grid { origin, cut };
    let (first, last) = grid.over(cut.intersection(bounds)?);
    Some(grid.tile(first)?.merge(grid.tile(last)?))
}

impl Grid {
    fn over(&self, seen: Rectangle<i32, Physical>) -> ((i32, i32), (i32, i32)) {
        let cell = |x: i32, y: i32| {
            (
                (x - self.origin.x).div_euclid(TILE),
                (y - self.origin.y).div_euclid(TILE),
            )
        };
        (
            cell(seen.loc.x, seen.loc.y),
            cell(seen.loc.x + seen.size.w - 1, seen.loc.y + seen.size.h - 1),
        )
    }

    fn tile(&self, (across, down): (i32, i32)) -> Option<Rectangle<i32, Physical>> {
        let (x, width) = span(
            self.origin.x + across * TILE,
            self.origin.x == self.cut.loc.x,
            (self.cut.loc.x, self.cut.size.w),
        )?;
        let (y, height) = span(
            self.origin.y + down * TILE,
            self.origin.y == self.cut.loc.y,
            (self.cut.loc.y, self.cut.size.h),
        )?;
        Some(Rectangle::new((x, y).into(), (width, height).into()))
    }
}

fn span(start: i32, cut: bool, (from, length): (i32, i32)) -> Option<(i32, i32)> {
    if !cut {
        return Some((start, TILE));
    }
    let (start, end) = (start.max(from), (start + TILE).min(from + length));
    (end > start).then_some((start, end - start))
}

fn picture(
    id: Id,
    passes: Option<&Passes>,
    drawn: &Drawn,
    look: &Look,
    area: Rectangle<i32, Physical>,
) -> OutputElement {
    let colors = |light: bool, sampled: Sampled<Texture>| {
        let input = Input::Texture(sampled);
        if light {
            Draw::effect(
                &filtered_light::SHADER,
                &filtered::Params {
                    brightness: look.brightness,
                    saturation: look.saturation,
                },
                input,
            )
        } else {
            Draw::effect(
                &filtered::SHADER,
                &filtered::Params {
                    brightness: look.brightness,
                    saturation: look.saturation,
                },
                input,
            )
        }
    };
    let draw = match passes {
        Some(Passes {
            blur: Some(blur),
            history,
            ..
        }) => colors(true, sampled(&blur.done, history, (0.0, 0.0))),
        Some(Passes {
            cut: Some(cut),
            history,
            ..
        }) => {
            let sampled = sampled(cut, history, (0.0, 0.0));
            if look.colored() {
                colors(false, sampled)
            } else {
                Draw::Texture(sampled)
            }
        }
        _ => {
            let sampled = sampled(&drawn.texture, &drawn.history, (0.0, 0.0));
            match look.clip {
                _ if look.colored() => colors(false, sampled),
                Some(clip) => faded(sampled, area, Some(clip), look.fade, None),
                None => Draw::Texture(sampled),
            }
        }
    };
    Element::new(id, area, draw)
}

fn shadows(
    ids: &[Id],
    passes: &Passes,
    drawn: &Drawn,
    look: &Look,
    area: Rectangle<i32, Physical>,
) -> Vec<OutputElement> {
    look.shadows
        .iter()
        .zip(&passes.shadows)
        .zip(ids)
        .map(|((shadow, blur), id)| {
            let (texture, history) = match (blur, &passes.cut) {
                (Some(blur), _) => (&blur.done, &passes.history),
                (None, Some(cut)) => (cut, &passes.history),
                (None, None) => (&drawn.texture, &drawn.history),
            };
            // Moved by whole pixels where it is drawn, and by what is
            // left of a pixel within the texture, which is clear at its
            // edges.
            let whole = (shadow.offset.0.floor(), shadow.offset.1.floor());
            let texel = f64::from(area.size.w) / f64::from(texture.size().0);
            let shift = (
                (shadow.offset.0 - whole.0) / texel,
                (shadow.offset.1 - whole.1) / texel,
            );
            let geometry = Rectangle::new(
                (area.loc.x + whole.0 as i32, area.loc.y + whole.1 as i32).into(),
                area.size,
            );
            Element::new(
                *id,
                geometry,
                Draw::effect(
                    &symbolic::SHADER,
                    &symbolic::Params {
                        color: shadow.color,
                    },
                    Input::Texture(sampled(texture, history, shift)),
                ),
            )
        })
        .collect()
}

fn area(
    inner: &[OutputElement],
    look: &Look,
    bounds: Rectangle<i32, Physical>,
) -> Option<Rectangle<i32, Physical>> {
    let reach = look.reach().ceil() as i32;
    let seen = grown(bounds, look.spill());
    let mut extent = inner
        .iter()
        .filter_map(OutputElement::area)
        .reduce(Rectangle::merge)?
        .intersection(seen)?;
    if let Some((clip, _)) = look.clip {
        extent = extent.intersection(clip.to_i32_up())?;
    }
    let texel = 1_i32 << look.halvings();
    let room = grown(extent, reach);
    let align = |side: i32| side.saturating_add(texel - 1) / texel * texel;
    Some(Rectangle::new(
        room.loc,
        (align(room.size.w), align(room.size.h)).into(),
    ))
}

impl Passes {
    fn new(
        renderer: &mut Renderer,
        look: &Look,
        size: Size<i32, Physical>,
    ) -> Result<Self, VulkanError> {
        // The clip is cut before the picture is blurred or casts shadows;
        // alone, it cuts the picture as it is drawn.
        let cut = (look.clip.is_some()
            && (look.blurred() || look.colored() || !look.shadows.is_empty()))
        .then(|| gpu::texture(renderer, "group cut", (size.w, size.h)))
        .transpose()?;
        let blur = look
            .blurred()
            .then(|| Blur::new(renderer, size, halvings_of(look.blur)))
            .transpose()?;
        let shadows = look
            .shadows
            .iter()
            .map(|shadow| {
                let deviation = shadow.through(look.blur);
                (deviation.0 > 0.0 || deviation.1 > 0.0)
                    .then(|| Blur::new(renderer, size, halvings_of(deviation)))
                    .transpose()
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            look: look.passes(),
            size,
            simple_corners: renderer.simple_corners,
            cut,
            blur,
            shadows,
            history: Rc::new(History::default()),
        })
    }

    fn run(
        &mut self,
        renderer: &mut Renderer,
        picture: &Texture,
        area: Rectangle<i32, Physical>,
    ) -> Result<(), VulkanError> {
        let source = match (&self.cut, self.look.clip) {
            (Some(cut), Some((shape, radii))) => {
                let shape = Rectangle::new(
                    (
                        shape.loc.x - f64::from(area.loc.x),
                        shape.loc.y - f64::from(area.loc.y),
                    )
                        .into(),
                    shape.size,
                );
                let whole = Rectangle::from_size(area.size);
                let (width, height) = picture.size();
                let cutting = Element::new(
                    Id::new(),
                    whole,
                    faded(
                        Sampled {
                            image: picture.clone(),
                            src: Rectangle::from_size((f64::from(width), f64::from(height)).into()),
                            transform: Transform::Normal,
                            content: None,
                        },
                        whole,
                        Some((shape, radii)),
                        self.look.fade,
                        None,
                    ),
                );
                scene::draw_into(
                    renderer,
                    cut,
                    vec![cutting],
                    area.size,
                    Transform::Normal,
                    [0.0; 4],
                )?;
                cut
            }
            _ => picture,
        };
        if let Some(blur) = &self.blur {
            blur.run(renderer, source, self.look.blur)?;
        }
        for (shadow, blur) in self.look.shadows.iter().zip(&self.shadows) {
            if let Some(blur) = blur {
                blur.run(renderer, source, shadow.through(self.look.blur))?;
            }
        }
        self.history
            .changed(vec![Rectangle::from_size(Size::<i32, Buffer>::from((
                area.size.w,
                area.size.h,
            )))]);
        Ok(())
    }
}

fn halvings_of((across, down): (f64, f64)) -> u32 {
    halvings(across.max(down))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::testing::Gpu;

    const SIZE: (i32, i32) = (320, 240);

    fn erf(x: f64) -> f64 {
        let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
        let polynomial = t
            * (0.254_829_592
                + t * (-0.284_496_736
                    + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
        let value = 1.0 - polynomial * (-x * x).exp();
        value.copysign(x)
    }

    fn share(at: f64, (from, to): (f64, f64), deviation: f64) -> f64 {
        let below = |edge: f64| f64::midpoint(1.0, erf((edge - at) / (deviation * 2_f64.sqrt())));
        below(to) - below(from)
    }

    fn shadow(deviation: f64) -> Vec<u8> {
        let mut gpu = Gpu::any().expect("a GPU");
        let square = Rectangle::new((120, 80).into(), (80, 80).into());
        let inner = vec![Element::new(
            Id::new(),
            square,
            Draw::Solid([1.0, 0.0, 0.0, 1.0]),
        )];
        let look = Look {
            clip: None,
            blur: (0.0, 0.0),
            brightness: 1.0,
            saturation: 1.0,
            fade: [0.0; 4],
            shadows: vec![Cast {
                offset: (0.0, 0.0),
                deviation: (deviation, deviation),
                color: [0.0, 0.0, 0.0, 1.0],
            }],
            opacity: 1.0,
        };
        let whole = Rectangle::from_size(Size::from(SIZE));
        let elements = Layer::default()
            .elements(&mut gpu.renderer, inner, &look, (whole, false), "test")
            .expect("the layer draws");
        let cast = elements.into_iter().nth(1).expect("a shadow");
        let texture = gpu::texture(&mut gpu.renderer, "test", SIZE).expect("a texture");
        scene::draw_into(
            &mut gpu.renderer,
            &texture,
            vec![cast],
            Size::from(SIZE),
            Transform::Normal,
            [0.0; 4],
        )
        .expect("drawn");
        crate::gpu::testing::read(&mut gpu.renderer, &texture, whole)
            .expect("read back")
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[3])
            .collect()
    }

    #[test]
    fn a_shadow_is_the_gaussian_blur_of_its_shape_however_wide() {
        for deviation in [3.0, 12.0, 30.0] {
            let alpha = shadow(deviation);
            for (x, y) in [
                (160, 160),
                (160, 175),
                (160, 200),
                (100, 60),
                (210, 120),
                (160, 120),
            ] {
                let centre = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                let expected = share(centre.0, (120.0, 200.0), deviation)
                    * share(centre.1, (80.0, 160.0), deviation);
                let expected = (expected * 255.0).round() as i32;
                let seen = i32::from(alpha[(y * SIZE.0 + x) as usize]);
                assert!(
                    (seen - expected).abs() <= 3,
                    "deviation {deviation} at ({x}, {y}): {seen}, expected {expected}"
                );
            }
        }
    }

    #[test]
    fn a_wide_blur_is_of_a_picture_halved_until_it_is_narrow_enough() {
        assert_eq!(halvings(MAX_DEVIATION), 0);
        assert_eq!(halvings(MAX_DEVIATION * 1.5), 1);
        assert_eq!(halvings(MAX_DEVIATION * 5.0), 3);
        // What the halvings and the drawing back blur by is taken off.
        let left = left(30.0, 2);
        let blurred = (left * 4.0).powi(2) + 15.0 / 12.0 + 16.0 / 6.0;
        assert!((blurred - 900.0).abs() < 1e-9, "{blurred}");
    }

    fn counts(elements: &[OutputElement]) -> Vec<(*const History, u64)> {
        elements
            .iter()
            .filter_map(|element| match &element.draw {
                Draw::Texture(sampled)
                | Draw::Effect {
                    input: Input::Texture(sampled),
                    ..
                } => sampled
                    .content
                    .as_ref()
                    .map(|content| (Rc::as_ptr(&content.history), content.count)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_picture_is_drawn_again_only_when_what_is_in_it_changes() {
        let mut gpu = Gpu::any().expect("a GPU");
        let id = Id::new();
        let square = |x: i32| {
            vec![Element::new(
                id,
                Rectangle::new((x, 80).into(), (80, 80).into()),
                Draw::Solid([1.0, 0.0, 0.0, 1.0]),
            )]
        };
        let look = Look {
            clip: None,
            blur: (2.0, 2.0),
            brightness: 1.0,
            saturation: 1.0,
            fade: [0.0; 4],
            shadows: Vec::new(),
            opacity: 1.0,
        };
        let whole = Rectangle::from_size(Size::from(SIZE));
        let mut layer = Layer::default();
        let mut drawn = |layer: &mut Layer, x: i32, look: &Look| {
            let elements = layer
                .elements(&mut gpu.renderer, square(x), look, (whole, false), "test")
                .expect("the layer draws");
            (elements[0].geometry, counts(&elements))
        };
        let (first, before) = drawn(&mut layer, 120, &look);
        let (again, same) = drawn(&mut layer, 120, &look);
        assert_eq!((again, &same), (first, &before));
        // Moved whole, it is the same picture somewhere else.
        let (moved, after_move) = drawn(&mut layer, 140, &look);
        assert_eq!(moved.loc.x, first.loc.x + 20);
        assert_eq!(after_move, before);
        let wider = Look {
            blur: (4.0, 4.0),
            ..look
        };
        let (_, after) = drawn(&mut layer, 140, &wider);
        assert_ne!(after, before);
    }

    #[test]
    fn a_picture_is_drawn_again_when_corners_switch_between_simple_and_continuous() {
        use crate::{geometry::Scale, rounded::RoundedRect};
        let mut gpu = Gpu::any().expect("a GPU");
        let id = Id::new();
        let rounded = || {
            vec![
                RoundedRect::new(
                    id,
                    Rectangle::new((100.0, 60.0).into(), (80.0, 80.0).into()),
                    [1.0; 4],
                    Radii::all(20.0),
                    1.0,
                )
                .element(Scale::from(1.0)),
            ]
        };
        let look = Look {
            clip: Some((
                Rectangle::new((100.0, 60.0).into(), (80.0, 80.0).into()),
                Radii::all(20.0),
            )),
            blur: (2.0, 2.0),
            brightness: 1.0,
            saturation: 1.0,
            fade: [0.0; 4],
            shadows: Vec::new(),
            opacity: 1.0,
        };
        let whole = Rectangle::from_size(Size::from(SIZE));
        let mut layer = Layer::default();
        let first = counts(
            &layer
                .elements(&mut gpu.renderer, rounded(), &look, (whole, false), "test")
                .expect("the layer draws"),
        );
        let same = counts(
            &layer
                .elements(&mut gpu.renderer, rounded(), &look, (whole, false), "test")
                .expect("the layer draws"),
        );
        assert_eq!(same, first);
        gpu.renderer.simple_corners = true;
        let switched = counts(
            &layer
                .elements(&mut gpu.renderer, rounded(), &look, (whole, false), "test")
                .expect("the layer draws"),
        );
        assert_ne!(switched, first);
    }

    #[test]
    fn a_rounded_group_scrolled_past_the_edge_draws_only_what_comes_into_sight() {
        let mut gpu = Gpu::any().expect("a GPU");
        let ids: Vec<Id> = (0..30).map(|_| Id::new()).collect();
        // A rounded column of rows 2000 pixels tall, most of it below.
        let column = |top: i32| {
            let rows: Vec<OutputElement> = ids
                .iter()
                .enumerate()
                .map(|(row, &id)| {
                    let shade = row as f32 / 30.0;
                    Element::new(
                        id,
                        Rectangle::new(
                            (20, top + i32::try_from(row).unwrap() * 66).into(),
                            (280, 60).into(),
                        ),
                        Draw::Solid([shade, 0.0, 1.0 - shade, 1.0]),
                    )
                })
                .collect();
            let shape = Rectangle::new((20.0, f64::from(top)).into(), (280.0, 1980.0).into());
            let look = Look {
                clip: Some((shape, Radii::all(12.0))),
                blur: (0.0, 0.0),
                brightness: 1.0,
                saturation: 1.0,
                fade: [0.0; 4],
                shadows: Vec::new(),
                opacity: 1.0,
            };
            (rows, look)
        };
        let whole = Rectangle::from_size(Size::from(SIZE));
        let mut layer = Layer::default();
        let mut pictures = Vec::new();
        for step in 0..12 {
            let (rows, look) = column(100 - step * 8);
            let elements = layer
                .tiled(
                    &mut gpu.renderer,
                    &rows,
                    &look,
                    ((20, 100 - step * 8).into(), whole),
                    None,
                )
                .expect("the layer draws");
            pictures.push(counts(&elements));
        }
        // Moved by whole pixels, what was drawn is shown from where it was
        // drawn; a picture is drawn only where more of the column shows.
        let drawn_again: usize = pictures
            .windows(2)
            .map(|pair| {
                pair[1]
                    .iter()
                    .filter(|seen| !pair[0].contains(seen))
                    .count()
            })
            .sum();
        assert!(
            drawn_again <= 1,
            "{drawn_again} pictures drawn again in 11 steps"
        );
    }

    #[test]
    fn content_scrolled_within_a_still_clip_is_shown_from_the_tiles_it_was_drawn_in() {
        let mut gpu = Gpu::any().expect("a GPU");
        let ids: Vec<Id> = (0..30).map(|_| Id::new()).collect();
        // Rows 2000 pixels tall scrolled up through a still view, faded at
        // its top and bottom.
        let view = Rectangle::<f64, Physical>::new((20.0, 40.0).into(), (280.0, 600.0).into());
        let look = Look {
            clip: Some((view, Radii::all(0.0))),
            blur: (0.0, 0.0),
            brightness: 1.0,
            saturation: 1.0,
            fade: [0.0, 0.0, 24.0, 24.0],
            shadows: Vec::new(),
            opacity: 1.0,
        };
        let rows = |top: i32| -> Vec<OutputElement> {
            ids.iter()
                .enumerate()
                .map(|(row, &id)| {
                    let shade = row as f32 / 30.0;
                    Element::new(
                        id,
                        Rectangle::new(
                            (20, top + i32::try_from(row).unwrap() * 66).into(),
                            (280, 60).into(),
                        ),
                        Draw::Solid([shade, 0.0, 1.0 - shade, 1.0]),
                    )
                })
                .collect()
        };
        let whole = Rectangle::from_size(Size::from(SIZE));
        let mut layer = Layer::default();
        let mut pictures = Vec::new();
        for step in 0..12 {
            let top = 40 - step * 8;
            let elements = layer
                .tiled(
                    &mut gpu.renderer,
                    &rows(top),
                    &look,
                    ((20, top).into(), whole),
                    None,
                )
                .expect("the layer draws");
            for element in &elements {
                let area = element.area().expect("a tile shows");
                assert!(
                    area.intersection(whole_pixels(view)) == Some(area),
                    "{area:?} is cut to the view"
                );
            }
            pictures.push(counts(&elements));
        }
        let drawn_again: usize = pictures
            .windows(2)
            .map(|pair| {
                pair[1]
                    .iter()
                    .filter(|seen| !pair[0].contains(seen))
                    .count()
            })
            .sum();
        assert!(
            drawn_again <= 1,
            "{drawn_again} pictures drawn again in 11 steps"
        );
    }

    #[test]
    fn extreme_blur_deviation_caps_halvings_and_bounds_area() {
        for deviation in [1.0e11, f64::INFINITY] {
            let level = halvings(deviation);
            assert!(
                1_i32.checked_shl(level).is_some_and(|texel| texel > 0),
                "halvings({deviation}) = {level} overflows i32 texel"
            );
        }
        assert_eq!(halvings(f64::NAN), 0);

        let square = Element::new(
            Id::new(),
            Rectangle::new((100, 80).into(), (40, 40).into()),
            Draw::Solid([1.0; 4]),
        );
        let look = Look {
            clip: None,
            blur: (1.0e11, 1.0e11),
            brightness: 1.0,
            saturation: 1.0,
            fade: [0.0; 4],
            shadows: Vec::new(),
            opacity: 1.0,
        };
        let bounds = Rectangle::from_size(Size::from(SIZE));
        let sized = area(&[square], &look, bounds).expect("visible blurred area");
        let texel = 1_i32 << look.halvings();
        assert!(texel > 0);
        assert!(sized.size.w > 0 && sized.size.h > 0);
        assert_eq!(sized.size.w % texel, 0);
        assert_eq!(sized.size.h % texel, 0);
    }
}
