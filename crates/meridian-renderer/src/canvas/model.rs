//! A canvas as it is kept to be drawn: its tree, the animations running on
//! it, and the pictures and coverage kept from drawing it before.

use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use foldhash::{HashMap, HashMapExt, HashSet};
use meridian_canvas::{
    Animation, Channel, Curve, Decoder, Edit, Effect, FontId, ImageId, Invalid, Malformed, Motion,
    NodeData, NodeId, Rect, Tree,
};
use meridian_vulkan::Texture;

use super::{GlassPane, Layer, Layers, Shapes, spinner::SpinnerClock};
use crate::{
    OutputElement,
    face::Face,
    geometry::{Buffer, Logical, Physical, Rectangle, Scale, Size},
    scene::{self, Id},
    target::Target,
    text::Hinting,
};

/// How long a picture a canvas was drawn through is kept once it is not,
/// for what draws through it again soon, as a card opened again, to take
/// it up from cache without redrawing the whole group.
pub const PICTURES_KEPT_FOR: Duration = Duration::from_secs(10);

// Full-window fade/stretch pictures and off-display snapshot sights stay warm
// across short spring overshoots without holding large buffers for 10 seconds.
pub(super) const TRANSIENT_KEPT_FOR: Duration = Duration::from_secs(2);

/// How a canvas' animations play.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    /// How many times faster than usual; infinite, there at once, when
    /// animations are off.
    pub speed: f64,
    /// Asked for less motion: what moves or goes on and on gets there at
    /// once.
    pub reduced: bool,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            speed: 1.0,
            reduced: false,
        }
    }
}

/// An edit a canvas did not take.
#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error(transparent)]
    Malformed(#[from] Malformed),
    #[error(transparent)]
    Invalid(#[from] Invalid),
}

/// What a surface shows of its canvas once a commit is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    /// It has none: it shows its buffer, if any.
    None,
    /// It has one, which shows nothing.
    Hidden,
    /// It has one this large.
    Shown(Size<i32, Logical>),
}

#[derive(Debug)]
enum Given {
    Reading,
    Read(Arc<Face>),
    Unreadable,
}

/// The fonts and images canvases draw, by the handles their client gave
/// them.
#[derive(Debug, Default)]
pub struct Resources {
    fonts: HashMap<u32, Given>,
    images: HashMap<u32, Image>,
    slots: HashMap<u32, Rc<scene::History>>,
    capturing: HashSet<u32>,
    changes: u64,
}

impl Resources {
    pub fn font(&self, id: FontId) -> Option<&Arc<Face>> {
        match self.fonts.get(&id.0)? {
            Given::Read(face) => Some(face),
            Given::Reading | Given::Unreadable => None,
        }
    }

    pub fn has_font(&self, handle: u32) -> bool {
        self.fonts.contains_key(&handle)
    }

    /// Whether font `handle` is still being read: text in it shows once it
    /// is.
    pub fn reading_font(&self, handle: u32) -> bool {
        matches!(self.fonts.get(&handle), Some(Given::Reading))
    }

    pub fn set_font(&mut self, handle: u32, face: Arc<Face>) {
        self.fonts.insert(handle, Given::Read(face));
        self.changes += 1;
    }

    /// Font `handle`, without a face until it is read.
    pub fn read_font(&mut self, handle: u32) {
        self.fonts.insert(handle, Given::Reading);
        self.changes += 1;
    }

    /// Font `handle`, which cannot be read: text in it shows nothing.
    pub fn unreadable_font(&mut self, handle: u32) {
        self.fonts.insert(handle, Given::Unreadable);
        self.changes += 1;
    }

    pub fn remove_font(&mut self, handle: u32) {
        self.fonts.remove(&handle);
        self.changes += 1;
    }

    pub fn image(&self, id: ImageId) -> Option<&Image> {
        self.images.get(&id.0)
    }

    pub fn set_image(&mut self, handle: u32, image: Image) {
        self.images.insert(handle, image);
        self.changes += 1;
    }

    /// Allocates a live image slot under `handle` for in-place frame swaps.
    pub fn create_image_slot(&mut self, handle: u32) {
        self.slots
            .entry(handle)
            .or_insert_with(|| Rc::new(scene::History::default()));
        self.changes += 1;
    }

    /// Swaps `slot` to display pre-imported `source` with optional partial `damage`.
    pub fn present_slot(
        &mut self,
        slot: u32,
        source: u32,
        held: Option<scene::Held>,
        damage: Vec<Rectangle<i32, Buffer>>,
    ) -> bool {
        let Some(texture) = self.images.get(&source).map(|img| img.texture.clone()) else {
            return false;
        };
        self.update_slot_texture(slot, texture, held, damage);
        true
    }

    /// Updates `slot` directly with `texture`, `held`, and partial `damage`.
    pub fn update_slot_texture(
        &mut self,
        slot: u32,
        texture: Texture,
        held: Option<scene::Held>,
        damage: Vec<Rectangle<i32, Buffer>>,
    ) {
        let history = Rc::clone(
            self.slots
                .entry(slot)
                .or_insert_with(|| Rc::new(scene::History::default())),
        );
        let damage = if damage.is_empty() {
            let (w, h) = texture.size();
            vec![Rectangle::from_size(Size::from((
                w.cast_signed(),
                h.cast_signed(),
            )))]
        } else {
            damage
        };
        history.changed(damage);
        self.images.insert(
            slot,
            Image {
                texture,
                held,
                content: Some(scene::Content::of_surface(&history)),
            },
        );
        self.changes += 1;
    }

    /// Lets go of image `handle`, and of making it.
    pub fn remove_image(&mut self, handle: u32) {
        self.images.remove(&handle);
        self.slots.remove(&handle);
        self.capturing.remove(&handle);
        self.changes += 1;
    }

    /// Image `handle` is an output's picture on its way.
    pub fn capture(&mut self, handle: u32) {
        self.capturing.insert(handle);
    }

    /// Whether image `handle` was still on its way, which it no longer is.
    pub fn captured(&mut self, handle: u32) -> bool {
        self.capturing.remove(&handle)
    }

    /// Whether `handle` names an image, or one on its way.
    pub fn image_handle_used(&self, handle: u32) -> bool {
        self.images.contains_key(&handle)
            || self.slots.contains_key(&handle)
            || self.capturing.contains(&handle)
    }

    /// Drops all GPU textures kept in this resource table, as when the logical
    /// device is recreated after a reset.
    pub fn drop_gpu_images(&mut self) {
        if !self.images.is_empty() {
            self.images.clear();
            self.changes += 1;
        }
    }

    pub fn changes(&self) -> u64 {
        self.changes
    }
}

/// A picture on the GPU, and what its buffer is kept for while it is read.
#[derive(Debug, Clone)]
pub struct Image {
    pub texture: Texture,
    pub held: Option<scene::Held>,
    pub content: Option<scene::Content>,
}

/// A rectangle of a canvas whose place is kept as last drawn: in its
/// surface's coordinates, and in its output's pixels.
#[derive(Debug, Clone, Copy)]
pub struct Marked {
    pub rect: Rectangle<f64, Logical>,
    pub placed: Option<Rectangle<f64, Physical>>,
}

impl Marked {
    pub fn new(rect: Rectangle<f64, Logical>) -> Self {
        Self { rect, placed: None }
    }
}

/// What is kept with each node to draw it from frame to frame.
#[derive(Debug, Default)]
pub struct Drawn {
    /// Of its elements: the shape, and its border.
    pub ids: [Id; 2],
    /// Of a text's elements, one for each run of glyphs it is drawn in.
    pub runs: RefCell<Vec<Id>>,
    /// What it may draw over, as worked out when the tree had taken that
    /// many edits.
    pub reach: Cell<Option<(u64, Option<Rect>)>>,
    /// Whether it is a sticky group or holds one, as worked out when the
    /// tree had taken that many edits.
    pub sticks: Cell<Option<(u64, bool)>>,
}

/// A canvas' tree, the animations running on it, and what is kept from
/// drawing it.
#[derive(Debug)]
pub struct Model {
    pub tree: Tree<Drawn>,
    motions: HashMap<(NodeId, Channel), Motion>,
    moving_channels: HashMap<NodeId, u16>,
    /// The pictures it was last drawn through, for `sight`.
    pub pictures: Pictures,
    sight: Option<Sight>,
    apart: Vec<(Sight, Pictures)>,
    /// Its panes of glass as last drawn, and the element under all it
    /// draws, which what is behind it starts under.
    pub glass: Vec<GlassPane>,
    /// Where the window it shows lay when it was last drawn, if it shows
    /// one: its glass blurs only what is within it.
    pub window: Option<Rectangle<f64, Physical>>,
    /// Where what is behind it is measured.
    pub gauge: Option<Marked>,
    /// Where the color of the window shown at it is told.
    pub tint: Option<Marked>,
    pub floor: Id,
    /// Accumulated progress of each spinner so speed changes do not jump.
    pub spinners: HashMap<NodeId, SpinnerClock>,
    /// Whether a visible spinner was drawn last time.
    pub spinning: bool,
    /// The pace animations and spinners play at.
    pub pace: Pace,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            tree: Tree::default(),
            motions: HashMap::new(),
            moving_channels: HashMap::new(),
            pictures: Pictures::default(),
            sight: None,
            apart: Vec::new(),
            glass: Vec::new(),
            window: None,
            gauge: None,
            tint: None,
            floor: Id::new(),
            spinners: HashMap::new(),
            spinning: false,
            pace: Pace::default(),
        }
    }
}

/// What a canvas is drawn for, which it keeps pictures of its own for: the
/// scale they are drawn at before any stretch, the colors they are drawn
/// in, and whether they go into a display's frame. The GPU draws a
/// display's frame only once all of it is built, so a draw for anything
/// else in between, as a window drawn alone for the color along its
/// edges, would leave what it drew in the pictures that frame shows.
#[derive(Debug, Clone, Copy)]
pub struct Sight {
    pub scale: Scale<f64>,
    pub target: Target,
    pub display: bool,
}

impl Sight {
    fn is(&self, other: &Self) -> bool {
        // A stretched canvas' scale comes back from the stretch a hair off.
        let near = |one: f64, other: f64| (one - other).abs() < 1e-9;
        near(self.scale.x, other.scale.x)
            && near(self.scale.y, other.scale.y)
            && self.target == other.target
            && self.display == other.display
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ElementsKey {
    pub root: NodeId,
    pub root_changed: u64,
    pub resources: u64,
    pub icons: u64,
    pub glyphs: u64,
    pub hinting: Hinting,
    pub origin: (u64, u64),
    pub scale: (u64, u64),
    pub alpha: u32,
    pub bounds: Rectangle<i32, Physical>,
    pub surface: Rectangle<i32, Physical>,
    pub target: Target,
    pub display: bool,
    pub shape: Option<([u64; 4], [u64; 4])>,
    pub simple_corners: bool,
    pub floor: Id,
    pub gauge: Option<[u64; 4]>,
    pub tint: Option<[u64; 4]>,
}

#[derive(Debug)]
pub(super) struct CachedElements {
    pub key: ElementsKey,
    pub elements: Vec<OutputElement>,
    pub glass: Vec<GlassPane>,
    pub active_layers: Vec<(NodeId, usize)>,
}

/// The pictures and coverage kept from drawing a canvas for one sight.
#[derive(Debug, Default)]
pub struct Pictures {
    /// Of groups drawn on their own.
    pub layers: Layers,
    /// The coverage of its paths, and of glyphs too large for a page.
    pub shapes: Shapes,
    /// What it draws in the window's corners, each corner a picture cut to
    /// the window's rounded shape; or all it draws as the first, when the
    /// shape does not lie on whole pixels. A set for each run between its
    /// panes of glass, as the pictures below.
    pub shaped: Vec<[Layer; 4]>,
    /// All it draws in one picture for each run between its panes of
    /// glass, while it fades as one, and when it last did.
    pub faded: Vec<Layer>,
    pub faded_used: Option<Instant>,
    /// All it draws in one picture at its own scale for each run between
    /// its panes of glass, while it is drawn stretched, and when it last
    /// was.
    pub stretched: Vec<Layer>,
    pub stretched_used: Option<Instant>,
    /// Last resting element list and glass panes built for this sight.
    pub(super) elements: Option<CachedElements>,
    /// Key seen on the previous cacheable frame so caching promotes only on
    /// two consecutive identical frames.
    pub(super) last_elements_key: Option<ElementsKey>,
    /// When it was last drawn through, while they are kept from then.
    pub drawn: Option<Instant>,
}

impl Pictures {
    fn remove_node(&mut self, node: NodeId) {
        self.layers.remove_node(node);
        self.shapes.remove_node(node);
    }

    fn until(&self, drawn_kept_for: Duration) -> Option<Instant> {
        let transient = [self.faded_used, self.stretched_used]
            .into_iter()
            .flatten()
            .map(|used| used + TRANSIENT_KEPT_FOR);
        self.drawn
            .map(|used| used + drawn_kept_for)
            .into_iter()
            .chain(transient)
            .chain(self.layers.until(PICTURES_KEPT_FOR))
            .min()
    }

    fn let_go(&mut self, now: Instant, drawn_kept_for: Duration) {
        let gone = |used: Option<Instant>, ttl: Duration| {
            used.is_some_and(|used| now.saturating_duration_since(used) >= ttl)
        };
        if gone(self.drawn, drawn_kept_for) {
            self.layers = Layers::default();
            self.shapes = Shapes::default();
            self.shaped = Vec::new();
            self.elements = None;
            self.last_elements_key = None;
            self.drawn = None;
        }
        if self.drawn.is_none() || gone(self.faded_used, TRANSIENT_KEPT_FOR) {
            self.faded = Vec::new();
            self.faded_used = None;
        }
        if self.drawn.is_none() || gone(self.stretched_used, TRANSIENT_KEPT_FOR) {
            self.stretched = Vec::new();
            self.stretched_used = None;
        }
        self.layers.let_go(now, PICTURES_KEPT_FOR);
    }
}

impl Model {
    /// Drops all cached GPU pictures kept for this canvas so they are redrawn
    /// on a recreated device.
    pub fn clear_pictures(&mut self) {
        self.pictures = Pictures::default();
        self.sight = None;
        self.apart.clear();
    }

    /// A node's values as shown at `now`, its animations where they are.
    pub fn shown<'a>(&self, id: NodeId, data: &'a NodeData, now: Instant) -> Cow<'a, NodeData> {
        if self.moving_channels.is_empty() {
            return Cow::Borrowed(data);
        }
        let mut shown = Cow::Borrowed(data);
        let Some(&mask) = self.moving_channels.get(&id) else {
            return shown;
        };
        for (bit, channel) in Channel::ALL.into_iter().enumerate() {
            if mask & (1u16 << bit) != 0
                && let Some(motion) = self.motions.get(&(id, channel))
            {
                shown.to_mut().set_channel(channel, motion.value(now));
            }
        }
        shown
    }

    /// A refresh at `shown` drew it, which tells how long before each the
    /// channels a finger moves are drawn where it had them.
    pub fn drawn_at(&mut self, shown: Instant) {
        for motion in self.motions.values_mut() {
            motion.drawn_at(shown);
        }
    }

    /// The nodes on their way somewhere.
    pub fn moving(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.motions.keys().map(|&(id, _)| id)
    }

    /// Where a node's `channel` on its way somewhere started from.
    pub fn started_from(&self, id: NodeId, channel: Channel) -> Option<[f32; 4]> {
        self.motions.get(&(id, channel)).map(Motion::started_from)
    }

    /// Whether any node is on its way somewhere, or a moving spinner shows.
    pub fn animating(&self) -> bool {
        !self.motions.is_empty() || (self.spinning && super::spinner::moves(self.pace))
    }

    /// Whether any node is on its way to rest; not one going on until its
    /// client ends it, as a caret blinks, nor a spinner.
    pub fn settling(&self) -> bool {
        self.motions.values().any(|motion| motion.ends().is_some())
    }

    /// Ends the animations that have come to rest by `now`, calling
    /// `settled` with the cookie of each the client asked to hear of.
    pub fn settle(&mut self, now: Instant, mut settled: impl FnMut(u32)) {
        self.motions.retain(|&(node, channel), motion| {
            if !motion.done(now) {
                return true;
            }
            if motion.cookie() != 0 {
                settled(motion.cookie());
            }
            clear_channel(&mut self.moving_channels, node, channel);
            false
        });
    }

    /// When the first animation the client asked to hear of comes to rest;
    /// none while none will by itself.
    pub fn settles_at(&self) -> Option<Instant> {
        self.motions
            .values()
            .filter(|motion| motion.cookie() != 0)
            .filter_map(Motion::ends)
            .min()
    }

    /// Updates the pace animations and spinners play at, advancing running
    /// spinners to `now` at the previous pace so their arcs do not jump.
    pub fn set_pace(&mut self, pace: Pace, now: Instant) {
        if self.pace == pace {
            return;
        }
        for clock in self.spinners.values_mut() {
            clock.advance(now, self.pace);
        }
        self.pace = pace;
    }

    /// Applies encoded edits at `now`, their animations playing at `pace`:
    /// whether they started one, and the first that cannot be applied, the
    /// rest left as they are.
    pub fn apply(&mut self, bytes: &[u8], now: Instant, pace: Pace) -> (bool, Option<Refused>) {
        self.set_pace(pace, now);
        let mut effects = Vec::new();
        let mut started = false;
        for edit in Decoder::new(bytes) {
            let applied = edit.map_err(Refused::from).and_then(|edit| {
                effects.clear();
                if let Edit::Node { id, node } = &edit {
                    if matches!(node, NodeData::Spinner(_)) {
                        self.spinners
                            .entry(*id)
                            .or_insert_with(|| SpinnerClock::start(now));
                    } else {
                        self.spinners.remove(id);
                    }
                }
                self.tree.apply(edit, &mut effects).map_err(Refused::from)
            });
            if let Err(refused) = applied {
                return (started, Some(refused));
            }
            self.pictures.elements = None;
            self.pictures.last_elements_key = None;
            for effect in effects.drain(..) {
                started |= self.take(&effect, now, pace);
            }
        }
        (started, None)
    }

    fn take(&mut self, effect: &Effect, now: Instant, pace: Pace) -> bool {
        match *effect {
            Effect::Animate { animation, from } => {
                let key = (animation.node, animation.channel);
                if self
                    .motions
                    .get_mut(&key)
                    .is_some_and(|running| running.amend(&animation, now))
                {
                    return true;
                }
                let (value, velocity) =
                    self.motions.get(&key).map_or((from, [0.0; 4]), |running| {
                        (running.value(now), running.velocity(now))
                    });
                let speed = speed(&animation, pace);
                self.motions
                    .insert(key, Motion::new(&animation, value, velocity, now, speed));
                *self.moving_channels.entry(animation.node).or_insert(0) |=
                    channel_bit(animation.channel);
                true
            }
            Effect::Set { node, channel } => {
                if self.motions.remove(&(node, channel)).is_some() {
                    clear_channel(&mut self.moving_channels, node, channel);
                }
                false
            }
            Effect::Destroyed(node) => {
                if self.moving_channels.remove(&node).is_some() {
                    self.motions.retain(|(of, _), _| *of != node);
                }
                self.spinners.remove(&node);
                self.pictures.remove_node(node);
                for (_, pictures) in &mut self.apart {
                    pictures.remove_node(node);
                }
                false
            }
        }
    }

    /// What the surface shows of it.
    pub fn content(&self) -> Content {
        let (width, height) = self.tree.size();
        let size = Size::from((
            i32::try_from(width).unwrap_or(i32::MAX),
            i32::try_from(height).unwrap_or(i32::MAX),
        ));
        if self.tree.root().is_some() && size.w > 0 && size.h > 0 {
            Content::Shown(size)
        } else {
            Content::Hidden
        }
    }

    /// Takes up the pictures kept for `sight` to draw through, keeping
    /// those it was drawn through before apart, and returns the canonical
    /// scale stored for that sight so stretched draws keep bit-identical
    /// tile cache keys across frames.
    pub fn draw_for(&mut self, sight: Sight) -> Scale<f64> {
        if let Some(drawn) = self.sight
            && drawn.is(&sight)
        {
            return drawn.scale;
        }
        let kept = (self.apart.iter())
            .position(|(apart, _)| apart.is(&sight))
            .map(|at| self.apart.swap_remove(at));
        let (canonical, pictures) = match kept {
            Some((apart, pictures)) => (apart, pictures),
            None => (sight, Pictures::default()),
        };
        let before = std::mem::replace(&mut self.pictures, pictures);
        if let Some(drawn) = self.sight.replace(canonical)
            && before.drawn.is_some()
        {
            self.apart.push((drawn, before));
        }
        canonical.scale
    }

    /// When the first of its pictures not drawn through lately is let go
    /// of.
    pub fn pictures_until(&self) -> Option<Instant> {
        let primary_ttl = sight_ttl(self.sight);
        std::iter::once((primary_ttl, &self.pictures))
            .chain(
                self.apart
                    .iter()
                    .map(|(sight, pictures)| (sight_ttl(Some(*sight)), pictures)),
            )
            .filter_map(|(ttl, pictures)| pictures.until(ttl))
            .min()
    }

    /// Lets go of the pictures not drawn through for a while: all of those
    /// for what it was not drawn for in that while.
    pub fn let_go_of_pictures(&mut self, now: Instant) {
        self.pictures.let_go(now, sight_ttl(self.sight));
        for (sight, pictures) in &mut self.apart {
            pictures.let_go(now, sight_ttl(Some(*sight)));
        }
        self.apart.retain(|(_, pictures)| pictures.drawn.is_some());
    }
}

fn sight_ttl(sight: Option<Sight>) -> Duration {
    if sight.is_some_and(|sight| !sight.display) {
        TRANSIENT_KEPT_FOR
    } else {
        PICTURES_KEPT_FOR
    }
}

fn channel_bit(channel: Channel) -> u16 {
    let index = Channel::ALL.iter().position(|&c| c == channel).unwrap_or(0);
    1u16 << index
}

fn clear_channel(moving: &mut HashMap<NodeId, u16>, node: NodeId, channel: Channel) {
    if let Some(mask) = moving.get_mut(&node) {
        *mask &= !channel_bit(channel);
        if *mask == 0 {
            moving.remove(&node);
        }
    }
}

fn speed(animation: &Animation, pace: Pace) -> f64 {
    let moves = matches!(
        animation.channel,
        Channel::Translation | Channel::Scale | Channel::Turn | Channel::Bounds
    ) || matches!(
        animation.curve,
        Curve::Leap { .. } | Curve::Sweep { .. } | Curve::Wave { .. }
    );
    if pace.reduced && moves {
        f64::INFINITY
    } else {
        pace.speed
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use meridian_canvas::{Animation, Channel, Curve, Edit, Group, NodeData, NodeId};

    use super::{Model, Pace, speed};

    #[test]
    fn an_animation_asked_of_comes_to_rest_when_it_ends_and_only_it_is_waited_for() {
        let node = NodeId(std::num::NonZeroU32::MIN);
        let fade = |target, cookie| {
            Edit::Animate(Animation {
                node,
                channel: Channel::Opacity,
                target: [target, 0.0, 0.0, 0.0],
                velocity: None,
                curve: Curve::Spring { response: 0.3 },
                cookie,
            })
        };
        let mut bytes = Vec::new();
        Edit::Node {
            id: node,
            node: NodeData::Group(Group::default()),
        }
        .write(&mut bytes);
        fade(0.5, 0).write(&mut bytes);
        let now = Instant::now();
        let mut model = Model::default();
        let (started, refused) = model.apply(&bytes, now, Pace::default());
        assert!(started && refused.is_none());
        assert_eq!(model.settles_at(), None, "nothing asked to hear of it");

        let mut bytes = Vec::new();
        fade(0.0, 7).write(&mut bytes);
        model.apply(&bytes, now, Pace::default());
        let rests = model.settles_at().expect("the fade asked of");
        assert!(rests > now);
        let mut told = Vec::new();
        let before = rests
            .checked_sub(Duration::from_millis(1))
            .expect("it rests after it started");
        model.settle(before, |cookie| told.push(cookie));
        assert!(told.is_empty(), "still on its way");
        model.settle(rests, |cookie| told.push(cookie));
        assert_eq!(told, [7]);
        assert_eq!(model.settles_at(), None);
    }

    #[test]
    fn asked_for_less_motion_a_fade_plays_and_a_pulse_or_a_move_rests() {
        let animation = |channel, curve| Animation {
            node: NodeId(std::num::NonZeroU32::MIN),
            channel,
            target: [1.0, 0.0, 0.0, 0.0],
            velocity: None,
            curve,
            cookie: 0,
        };
        let fade = animation(Channel::Opacity, Curve::Spring { response: 0.3 });
        let pulse = animation(
            Channel::Opacity,
            Curve::Sweep {
                span: [-0.7, 0.0, 0.0, 0.0],
                travel: 0.7,
                wait: 0.0,
            },
        );
        let slide = animation(Channel::Translation, Curve::Spring { response: 0.3 });
        let reduced = Pace {
            reduced: true,
            ..Pace::default()
        };
        assert!(speed(&fade, reduced).is_finite());
        assert!(speed(&pulse, reduced).is_infinite());
        assert!(speed(&slide, reduced).is_infinite());
        assert!(speed(&pulse, Pace::default()).is_finite());
    }

    #[test]
    fn draw_for_keeps_canonical_scale_across_stretch_rounding_jitter() {
        let mut model = Model::default();
        let base = super::Sight {
            scale: super::Scale::from((2.0, 2.0)),
            target: super::Target::SDR,
            display: true,
        };
        assert_eq!(model.draw_for(base), super::Scale::from((2.0, 2.0)));
        // Simulate `(2.0 * stretch) / stretch` drifting by 1 ULP.
        let jittered = super::Sight {
            scale: super::Scale::from((2.0_f64.next_down(), 2.0_f64.next_up())),
            ..base
        };
        assert_eq!(model.draw_for(jittered), super::Scale::from((2.0, 2.0)));
    }

    #[test]
    fn image_slot_present_preserves_identity_and_tracks_partial_damage() {
        let device = meridian_vulkan::Device::open(None, meridian_vulkan::Priority::Normal, false)
            .expect("device");
        let mut renderer = meridian_vulkan::Renderer::new(&device).expect("renderer");
        let fourcc = drm_fourcc::DrmFourcc::Argb8888 as u32;
        let pixels = vec![0u8; 64 * 64 * 4];
        let tex_a = renderer
            .import_memory(pixels.as_slice(), fourcc, (64, 64), 64 * 4, false)
            .expect("tex_a");
        let tex_b = renderer
            .import_memory(pixels.as_slice(), fourcc, (64, 64), 64 * 4, false)
            .expect("tex_b");

        let mut resources = super::Resources::default();
        resources.set_image(
            1,
            super::Image {
                texture: tex_a,
                held: None,
                content: None,
            },
        );
        resources.set_image(
            2,
            super::Image {
                texture: tex_b,
                held: None,
                content: None,
            },
        );
        resources.create_image_slot(10);
        assert!(resources.image_handle_used(10));

        assert!(resources.present_slot(10, 1, None, Vec::new()));
        let first = resources
            .image(super::ImageId(10))
            .expect("slot after first present")
            .content
            .as_ref()
            .expect("slot content")
            .clone();

        let partial = super::Rectangle::new((8, 12).into(), (16, 20).into());
        assert!(resources.present_slot(10, 2, None, vec![partial]));
        let second = resources
            .image(super::ImageId(10))
            .expect("slot after second present")
            .content
            .as_ref()
            .expect("slot content")
            .clone();

        assert!(std::rc::Rc::ptr_eq(&first.history, &second.history));
        assert!(first.across_textures && second.across_textures);
        let since = second
            .history
            .since(first.count)
            .expect("damage since first");
        assert_eq!(since, vec![partial]);
    }

    #[test]
    fn set_pace_updates_spinner_animating_state_without_new_edits() {
        use meridian_canvas::{Edit, NodeData, NodeId, Rect, Spinner};

        let t0 = Instant::now();
        let reduced = super::Pace {
            speed: 1.0,
            reduced: true,
        };
        let mut bytes = Vec::new();
        let id = NodeId(std::num::NonZeroU32::MIN);
        Edit::Node {
            id,
            node: NodeData::Spinner(Spinner {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 24.0,
                    height: 24.0,
                },
                color: [1.0, 1.0, 1.0, 1.0],
            }),
        }
        .write(&mut bytes);
        let mut model = Model::default();
        let (_, refused) = model.apply(&bytes, t0, reduced);
        assert!(refused.is_none());
        model.spinning = true;
        assert!(!model.animating(), "resting under reduced motion");

        model.set_pace(super::Pace::default(), t0 + Duration::from_millis(100));
        assert!(
            model.animating(),
            "resumes spinning immediately once pace allows motion"
        );
    }
}
