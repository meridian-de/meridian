//! What an output shows, as a list of plain draw data rebuilt every frame
//! from the shell's state, topmost first, and what changed of it since a
//! frame drawn before.

mod damage;
mod draw;
mod pixels;

use std::{
    any::Any,
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use meridian_vulkan::{Fenced, Params, Shader};

use crate::geometry::{Buffer, Physical, Point, Rectangle, Size, Transform};

pub use damage::{Drawn, Tracker};
pub use draw::{affine, instances, projection, sampling_matrix, texture_matrix};
pub use draw::{draw, draw_into, pass, pass_over, record_into};
pub use pixels::Pixels;

/// What an element draws from that its owner keeps until the frames
/// drawing it are fenced, a client's buffer: carried from the element to
/// the frame, and told the frame's fence.
#[derive(Clone)]
pub struct Held(Rc<dyn Holding>);

/// What a [`Held`] holds.
pub trait Holding: Fenced + Any {}

impl<T: Fenced + Any> Holding for T {}

impl Held {
    pub fn new(holding: impl Holding) -> Self {
        Self(Rc::new(holding))
    }

    /// What it holds, when that is a `T`.
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        (&*self.0 as &dyn Any).downcast_ref()
    }
}

impl Fenced for Held {
    fn fenced(&self, sync_file: std::os::fd::BorrowedFd<'_>) -> bool {
        self.0.fenced(sync_file)
    }
}

impl std::fmt::Debug for Held {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Held")
    }
}

/// Identifies one thing drawn from frame to frame: a surface, a shadow, a
/// titlebar. The same id may be drawn more than once in a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Id(u64);

impl Id {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl Default for Id {
    fn default() -> Self {
        Self::new()
    }
}

/// A picture on the GPU, compared by which picture it is.
pub trait Image: Clone {
    fn same(&self, other: &Self) -> bool;
    fn size(&self) -> Size<i32, Buffer>;
    /// Whether its rows are stored bottom first.
    fn y_inverted(&self) -> bool;
}

/// How many times a picture's content was drawn into, and where each time,
/// the last few kept.
#[derive(Debug, Default)]
pub struct History {
    changes: RefCell<VecDeque<Change>>,
}

type Change = (u64, Vec<Rectangle<i32, Buffer>>);

/// The most changes a history keeps: a frame drawn longer ago than this
/// many changes draws the whole picture again.
const KEPT_CHANGES: usize = 16;

impl History {
    /// Notes that the content changed where `damage` says: the count it is
    /// at now.
    pub fn changed(&self, damage: Vec<Rectangle<i32, Buffer>>) -> u64 {
        let mut changes = self.changes.borrow_mut();
        let count = changes.back().map_or(1, |(count, _)| count + 1);
        changes.push_back((count, damage));
        if changes.len() > KEPT_CHANGES {
            changes.pop_front();
        }
        count
    }

    /// The count of the last change, zero before any.
    pub fn count(&self) -> u64 {
        self.changes.borrow().back().map_or(0, |(count, _)| *count)
    }

    /// Where the content changed after it was at `count`; none when that
    /// is longer ago than the history keeps.
    pub fn since(&self, count: u64) -> Option<Vec<Rectangle<i32, Buffer>>> {
        let changes = self.changes.borrow();
        let now = changes.back().map_or(0, |(count, _)| *count);
        if count >= now {
            return Some(Vec::new());
        }
        let first = changes.front().map_or(now, |(count, _)| *count);
        if count + 1 < first {
            return None;
        }
        Some(
            changes
                .iter()
                .filter(|(at, _)| *at > count)
                .flat_map(|(_, damage)| damage.iter().copied())
                .collect(),
        )
    }
}

/// A picture's content where it changes over time: its history and the
/// count it was at when the element was made.
#[derive(Debug, Clone)]
pub struct Content {
    pub history: Rc<History>,
    pub count: u64,
    /// Whether the history goes on from one texture to the next, as a
    /// surface's does across the buffers its client hands over, each
    /// commit's damage said against what showed before.
    pub across_textures: bool,
}

impl Content {
    pub fn of(history: &Rc<History>) -> Self {
        Self {
            history: Rc::clone(history),
            count: history.count(),
            across_textures: false,
        }
    }

    /// A surface's, whose buffers each change only where it says.
    pub fn of_surface(history: &Rc<History>) -> Self {
        Self {
            across_textures: true,
            ..Self::of(history)
        }
    }

    fn goes_on_from(&self, before: &Self) -> bool {
        self.across_textures && Rc::ptr_eq(&self.history, &before.history)
    }
}

/// A texture drawn over an element's geometry.
#[derive(Debug, Clone)]
pub struct Sampled<T> {
    pub image: T,
    /// The part of it drawn, in its pixels.
    pub src: Rectangle<f64, Buffer>,
    /// How its pixels are turned to be drawn.
    pub transform: Transform,
    /// Its content, where it changes while it stays the same texture: a
    /// client's buffer drawn into again. None when it never changes.
    pub content: Option<Content>,
}

impl<T: Image> Sampled<T> {
    fn same_as(&self, other: &Self) -> bool {
        let same_content = self.image.same(&other.image)
            || matches!(
                (&self.content, &other.content),
                (Some(content), Some(before)) if content.goes_on_from(before)
            );
        same_content && self.src == other.src && self.transform == other.transform
    }
}

/// What an effect shader draws from: a texture, or coordinates across `src`
/// of a space `size` large, for a shape drawn from nothing.
#[derive(Debug, Clone)]
pub enum Input<T> {
    Texture(Sampled<T>),
    Space {
        src: Rectangle<f64, Buffer>,
        size: Size<i32, Buffer>,
    },
}

/// What an element draws.
#[derive(Debug, Clone)]
pub enum Draw<T> {
    Solid([f32; 4]),
    Texture(Sampled<T>),
    /// A shader with its parameters as its uniform block holds them.
    Effect {
        shader: &'static Shader,
        params: Rc<[u8]>,
        input: Input<T>,
    },
}

impl<T> Draw<T> {
    /// `shader` drawn from `input` with `params`.
    pub fn effect<P: Params>(shader: &'static Shader, params: &P, input: Input<T>) -> Self {
        let mut block = vec![0; P::SIZE];
        params.write(&mut block);
        Self::Effect {
            shader,
            params: block.into(),
            input,
        }
    }
}

impl<T: Image> Draw<T> {
    fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Solid(a), Self::Solid(b)) => a.map(f32::to_bits) == b.map(f32::to_bits),
            (Self::Texture(a), Self::Texture(b)) => a.same_as(b),
            (
                Self::Effect {
                    shader: a,
                    params: a_params,
                    input: a_input,
                },
                Self::Effect {
                    shader: b,
                    params: b_params,
                    input: b_input,
                },
            ) => {
                std::ptr::eq(*a, *b)
                    && a_params == b_params
                    && match (a_input, b_input) {
                        (Input::Texture(a), Input::Texture(b)) => a.same_as(b),
                        (
                            Input::Space {
                                src: a,
                                size: a_size,
                            },
                            Input::Space {
                                src: b,
                                size: b_size,
                            },
                        ) => a == b && a_size == b_size,
                        _ => false,
                    }
            }
            _ => false,
        }
    }

    fn sampled(&self) -> Option<&Sampled<T>> {
        match self {
            Self::Texture(sampled)
            | Self::Effect {
                input: Input::Texture(sampled),
                ..
            } => Some(sampled),
            _ => None,
        }
    }
}

/// One thing drawn on an output.
#[derive(Debug, Clone)]
pub struct Element<T> {
    pub id: Id,
    /// Where it is drawn, in output pixels.
    pub geometry: Rectangle<i32, Physical>,
    pub draw: Draw<T>,
    pub alpha: f32,
    /// Where it covers what is under it whole, in output pixels.
    pub opaque: Vec<Rectangle<i32, Physical>>,
    /// The only part of the output it shows on, its draw left as it is: a
    /// window cut to its frame, or kept to its workspace while it slides.
    pub clip: Option<Rectangle<i32, Physical>>,
    /// Where within it it draws nothing, so is not drawn over: the inside
    /// of a rim.
    pub hole: Option<Rectangle<i32, Physical>>,
    /// What must outlive the GPU's drawing of it, as the client buffer its
    /// texture reads.
    pub held: Option<Held>,
    /// How far from where its content changed what it draws changes too,
    /// in output pixels: for a shader reading its texture elsewhere than
    /// where it draws, as glass bending what is behind along its edge.
    pub reach: i32,
}

impl<T> Element<T> {
    /// Shown only within `clip` too.
    #[must_use]
    pub fn clipped(mut self, clip: Rectangle<i32, Physical>) -> Self {
        self.clip_to(clip);
        self
    }

    /// Shows only within `clip` too.
    pub fn clip_to(&mut self, clip: Rectangle<i32, Physical>) {
        self.clip = Some(
            self.clip
                .map_or(clip, |kept| kept.intersection(clip).unwrap_or_default()),
        );
    }

    /// Moved by `offset`, with its clip and where it is opaque.
    #[must_use]
    pub fn moved(mut self, offset: Point<i32, Physical>) -> Self {
        self.geometry.loc += offset;
        if let Some(clip) = &mut self.clip {
            clip.loc += offset;
        }
        for rect in &mut self.opaque {
            rect.loc += offset;
        }
        if let Some(hole) = &mut self.hole {
            hole.loc += offset;
        }
        self
    }

    /// Where it shows, in output pixels: its geometry within its clip.
    pub fn area(&self) -> Option<Rectangle<i32, Physical>> {
        match self.clip {
            Some(clip) => self.geometry.intersection(clip),
            None => Some(self.geometry).filter(|geometry| !geometry.is_empty()),
        }
    }
}

impl<T: Image> Element<T> {
    pub fn new(id: Id, geometry: Rectangle<i32, Physical>, draw: Draw<T>) -> Self {
        Self {
            id,
            geometry,
            draw,
            alpha: 1.0,
            opaque: Vec::new(),
            clip: None,
            hole: None,
            held: None,
            reach: 0,
        }
    }

    /// The same, holding nothing that must outlive drawing it: to compare
    /// a later frame's against without keeping a client's buffer.
    #[must_use]
    pub fn bare(&self) -> Self {
        Self {
            id: self.id,
            geometry: self.geometry,
            draw: self.draw.clone(),
            alpha: self.alpha,
            opaque: Vec::new(),
            clip: self.clip,
            hole: self.hole,
            held: None,
            reach: self.reach,
        }
    }

    /// What it draws, by name: a color, a texture, or the shader's.
    pub fn kind(&self) -> &'static str {
        match &self.draw {
            Draw::Solid(_) => "solid",
            Draw::Texture(_) => "texture",
            Draw::Effect { shader, .. } => shader.name,
        }
    }

    /// The count its changing content was at as it was made.
    pub fn content_count(&self) -> Option<u64> {
        Some(self.draw.sampled()?.content.as_ref()?.count)
    }

    /// Whether both draw the same where they are, but for content.
    pub fn same_as(&self, other: &Self) -> bool {
        self.geometry == other.geometry
            && self.clip == other.clip
            && self.hole == other.hole
            && self.reach == other.reach
            && self.alpha.to_bits() == other.alpha.to_bits()
            && self.draw.same_as(&other.draw)
    }

    fn content_damage(&self, count: u64) -> Option<Vec<Rectangle<i32, Physical>>> {
        let sampled = self.draw.sampled()?;
        let content = sampled.content.as_ref()?;
        let damage = content.history.since(count)?;
        let area = self.area()?;
        Some(
            damage
                .into_iter()
                .filter_map(|rect| buffer_to_output(sampled, self.geometry, rect, self.reach))
                .filter_map(|rect| rect.intersection(area))
                .collect(),
        )
    }
}

/// The whole pixels within `rect`, at least `margin` in from its sides
/// across and down: where what is opaque over `rect` is, wherever on a pixel
/// its edges fall.
pub fn opaque_within(
    rect: Rectangle<f64, Physical>,
    margin: (f64, f64),
) -> Option<Rectangle<i32, Physical>> {
    let (left, top) = (
        (rect.loc.x + margin.0).ceil(),
        (rect.loc.y + margin.1).ceil(),
    );
    let right = (rect.loc.x + rect.size.w - margin.0).floor();
    let bottom = (rect.loc.y + rect.size.h - margin.1).floor();
    (right > left && bottom > top).then(|| {
        Rectangle::new(
            (left as i32, top as i32).into(),
            ((right - left) as i32, (bottom - top) as i32).into(),
        )
    })
}

/// How far in from the edges of what is opaque a picture drawn `stretch`
/// times as large as its texels may not be, as the linear filter mixes each
/// texel with those beside it: half a texel, less half a pixel.
pub fn texel_margin(stretch: (f64, f64)) -> (f64, f64) {
    (
        ((stretch.0 - 1.0) / 2.0).max(0.0),
        ((stretch.1 - 1.0) / 2.0).max(0.0),
    )
}

// Maps top-left-origin buffer damage to output pixels via the inverse of
// `texture_matrix` (omitting `y_inverted` V-flip because damage rects stay
// top-left even for bottom-first storage), grown by a texel when scaled for
// linear filtering.
fn buffer_to_output<T: Image>(
    sampled: &Sampled<T>,
    geometry: Rectangle<i32, Physical>,
    rect: Rectangle<i32, Buffer>,
    reach: i32,
) -> Option<Rectangle<i32, Physical>> {
    let turned = sampled.transform.transform_size(sampled.src.size);
    let scaled = (turned.w - f64::from(geometry.size.w)).abs() > f64::EPSILON
        || (turned.h - f64::from(geometry.size.h)).abs() > f64::EPSILON;
    let grow = i32::from(scaled);
    let size = sampled.image.size().to_f64();
    let bounds = if reach > 0 {
        Rectangle::from_size(size)
    } else {
        sampled.src
    };
    let rect = Rectangle::<i32, Buffer>::new(
        Point::from((rect.loc.x - grow, rect.loc.y - grow)),
        Size::from((rect.size.w + 2 * grow, rect.size.h + 2 * grow)),
    )
    .to_f64()
    .intersection(bounds)?;
    let to_texture = draw::texture_matrix(
        sampled.src,
        Rectangle::from_size(geometry.size),
        sampled.image.size(),
        sampled.transform,
    );
    let to_local = to_texture.inverse();
    let corners = [
        (rect.loc.x, rect.loc.y),
        (rect.loc.x + rect.size.w, rect.loc.y),
        (rect.loc.x, rect.loc.y + rect.size.h),
        (rect.loc.x + rect.size.w, rect.loc.y + rect.size.h),
    ]
    .map(|(x, y)| {
        to_local.transform_point2(glam::Vec2::new((x / size.w) as f32, (y / size.h) as f32))
    });
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for corner in corners {
        x0 = x0.min(corner.x);
        y0 = y0.min(corner.y);
        x1 = x1.max(corner.x);
        y1 = y1.max(corner.y);
    }
    // A hair inside a pixel edge is that edge, not the next pixel.
    let (x0, y0) = ((x0 + 1e-3).floor() as i32, (y0 + 1e-3).floor() as i32);
    let (x1, y1) = ((x1 - 1e-3).ceil() as i32, (y1 - 1e-3).ceil() as i32);
    Rectangle::new(
        Point::from((geometry.loc.x + x0 - reach, geometry.loc.y + y0 - reach)),
        Size::from((x1 - x0 + 2 * reach, y1 - y0 + 2 * reach)),
    )
    .intersection(geometry)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A picture that is only a number and a size, for what does not touch
    /// the GPU.
    #[derive(Debug, Clone, PartialEq)]
    pub struct Picture(pub u32, pub (i32, i32));

    impl Image for Picture {
        fn same(&self, other: &Self) -> bool {
            self == other
        }

        fn size(&self) -> Size<i32, Buffer> {
            Size::from(self.1)
        }

        fn y_inverted(&self) -> bool {
            false
        }
    }

    pub fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new(Point::from((x, y)), Size::from((w, h)))
    }

    pub fn texture(image: Picture, content: Option<Content>) -> Draw<Picture> {
        let (w, h) = image.1;
        Draw::Texture(Sampled {
            src: Rectangle::from_size(Size::from((f64::from(w), f64::from(h)))),
            image,
            transform: Transform::Normal,
            content,
        })
    }

    #[test]
    fn a_history_says_what_changed_since_a_count_while_it_keeps_it() {
        let history = History::default();
        assert_eq!(history.count(), 0);
        let buffer = |x| Rectangle::<i32, Buffer>::new(Point::from((x, 0)), Size::from((1, 1)));
        for x in 0..20 {
            history.changed(vec![buffer(x)]);
        }
        assert_eq!(history.count(), 20);
        assert_eq!(history.since(20), Some(Vec::new()));
        assert_eq!(history.since(18), Some(vec![buffer(18), buffer(19)]));
        assert_eq!(history.since(4), Some((4..20).map(buffer).collect()));
        assert_eq!(history.since(3), None);
    }

    #[test]
    fn a_change_of_a_texture_drawn_larger_lands_scaled_and_a_texel_wider() {
        let draw = texture(Picture(1, (100, 50)), None);
        let Draw::Texture(sampled) = draw else {
            unreachable!()
        };
        let changed = Rectangle::<i32, Buffer>::new(Point::from((10, 10)), Size::from((10, 10)));
        assert_eq!(
            buffer_to_output(&sampled, rect(0, 0, 200, 100), changed, 0),
            Some(rect(18, 18, 24, 24))
        );
        assert_eq!(
            buffer_to_output(&sampled, rect(5, 5, 100, 50), changed, 0),
            Some(rect(15, 15, 10, 10))
        );
    }

    #[derive(Debug, Clone, PartialEq)]
    struct InvertedPicture((i32, i32));

    impl Image for InvertedPicture {
        fn same(&self, other: &Self) -> bool {
            self == other
        }

        fn size(&self) -> Size<i32, Buffer> {
            Size::from(self.0)
        }

        fn y_inverted(&self) -> bool {
            true
        }
    }

    #[test]
    fn y_inverted_buffer_damage_maps_to_top_left_output() {
        let history = Rc::new(History::default());
        let sampled = Sampled {
            image: InvertedPicture((100, 50)),
            src: Rectangle::from_size(Size::from((100.0, 50.0))),
            transform: Transform::Normal,
            content: Some(Content::of(&history)),
        };
        let top_rows = Rectangle::<i32, Buffer>::new(Point::from((0, 0)), Size::from((100, 10)));
        assert_eq!(
            buffer_to_output(&sampled, rect(5, 5, 100, 50), top_rows, 0),
            Some(rect(5, 5, 100, 10))
        );

        let id = Id::new();
        let make = |content| {
            Element::new(
                id,
                rect(5, 5, 100, 50),
                Draw::Texture(Sampled {
                    content: Some(content),
                    ..sampled.clone()
                }),
            )
        };
        let mut tracker = Tracker::default();
        let output = Size::from((200, 100));
        let _ = tracker.frame(vec![make(Content::of(&history))], output, 0, [0.0; 4]);
        history.changed(vec![top_rows]);
        let drawn = tracker.frame(vec![make(Content::of(&history))], output, 1, [0.0; 4]);
        assert_eq!(drawn.damage, vec![rect(5, 5, 100, 10)]);
    }

    #[test]
    fn only_whole_pixels_are_opaque_and_none_a_texel_stretched_mixes_in() {
        let exact = Rectangle::new(Point::from((10.4, 20.6)), Size::from((50.2, 30.0)));
        assert_eq!(opaque_within(exact, (0.0, 0.0)), Some(rect(11, 21, 49, 29)));
        assert_eq!(texel_margin((0.5, 1.0)), (0.0, 0.0));
        assert_eq!(
            opaque_within(exact, texel_margin((3.0, 1.0))),
            Some(rect(12, 21, 47, 29))
        );
        assert_eq!(opaque_within(exact, (30.0, 0.0)), None);
    }
}
