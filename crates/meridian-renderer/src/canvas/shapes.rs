//! Coverage kept for each path, and each glyph too large for a page of
//! them: rasterized once, drawn from frame to frame, and rasterized again
//! only when the shape or the part of it shown changes. Coverage is kept
//! in the shape's own pixels, from the whole pixel its placing starts in,
//! so moving it by whole pixels, or drawing it on another output at the
//! same scale, draws what is kept.

use foldhash::{HashMap, HashSet};

use drm_fourcc::DrmFourcc;
use meridian_canvas::{NodeId, Paint, PathElement};
use meridian_vulkan::{Renderer, Texture, VulkanError};

use crate::{
    geometry::{Physical, Rectangle},
    raster::{Rasterizer, Rule, Shape as Mask},
    text::Key,
};

/// The largest side a shape is kept whole at; one larger keeps only what
/// shows.
const MAX_WHOLE: i32 = 2048;

/// What a shape is drawn from: a path's elements and how it is painted,
/// its color aside, scaled across and down to output pixels and moved by
/// a share of a pixel each way; or a glyph.
#[derive(Debug, Clone, Copy)]
pub enum Shape<'a> {
    Path {
        elements: &'a [PathElement],
        paint: &'a Paint,
        placed: [f64; 4],
    },
    Glyph(Key),
}

#[derive(Debug)]
enum Owned {
    Path {
        elements: Vec<PathElement>,
        paint: Paint,
        placed: [u64; 4],
    },
    Glyph(Key),
}

impl Shape<'_> {
    fn is(&self, owned: &Owned) -> bool {
        match (self, owned) {
            (
                Self::Path {
                    elements,
                    paint,
                    placed,
                },
                Owned::Path {
                    elements: kept,
                    paint: kept_paint,
                    placed: kept_placed,
                },
            ) => {
                placed.map(f64::to_bits) == *kept_placed
                    && *elements == kept.as_slice()
                    && same_outline(paint, kept_paint)
            }
            (Self::Glyph(key), Owned::Glyph(kept)) => key == kept,
            _ => false,
        }
    }

    fn owned(&self) -> Owned {
        match *self {
            Self::Path {
                elements,
                paint,
                placed,
            } => Owned::Path {
                elements: elements.to_vec(),
                paint: paint.clone(),
                placed: placed.map(f64::to_bits),
            },
            Self::Glyph(key) => Owned::Glyph(key),
        }
    }
}

fn same_outline(one: &Paint, other: &Paint) -> bool {
    match (one, other) {
        (Paint::Fill { rule: one, .. }, Paint::Fill { rule: other, .. }) => one == other,
        (Paint::Stroke(one), Paint::Stroke(other)) => {
            one.width.to_bits() == other.width.to_bits()
                && one.cap == other.cap
                && one.join == other.join
                && one.miter_limit.to_bits() == other.miter_limit.to_bits()
                && one.dashes == other.dashes
                && one.dash_offset.to_bits() == other.dash_offset.to_bits()
        }
        _ => false,
    }
}

/// A shape's outline in its pixels: the pixels it takes, its lines and its
/// rule.
pub type Outlined = (Rectangle<i32, Physical>, Vec<[f32; 4]>, Rule);

/// A shape's coverage, and the pixels it was rasterized for.
pub type Coverage = (Texture, Rectangle<i32, Physical>);

#[derive(Debug)]
struct Kept {
    shape: Owned,
    whole: Rectangle<i32, Physical>,
    shown: Rectangle<i32, Physical>,
    texture: Texture,
}

/// By the node, and which of its shapes.
#[derive(Debug, Default)]
pub struct Shapes {
    kept: HashMap<(NodeId, u32), Kept>,
    drawn: HashSet<(NodeId, u32)>,
}

fn shown(
    whole: Rectangle<i32, Physical>,
    bounds: Rectangle<i32, Physical>,
) -> Option<Rectangle<i32, Physical>> {
    let visible = whole.intersection(bounds)?;
    Some(if whole.size.w <= MAX_WHOLE && whole.size.h <= MAX_WHOLE {
        whole
    } else {
        visible
    })
}

impl Shapes {
    /// The coverage of `shape` where it shows within `bounds`, and those
    /// pixels, both in its own pixels: kept from before when it is the same
    /// and as much of it is kept, rasterized from `outline` otherwise. None
    /// where nothing of it shows.
    ///
    /// # Errors
    /// When the GPU refuses a texture or a draw.
    pub fn coverage(
        &mut self,
        renderer: &mut Renderer,
        rasterizer: &mut Rasterizer,
        (at, shape): ((NodeId, u32), Shape<'_>),
        bounds: Rectangle<i32, Physical>,
        outline: impl FnOnce() -> Option<Outlined>,
    ) -> Result<Option<Coverage>, VulkanError> {
        self.drawn.insert(at);
        if let Some(kept) = self.kept.get(&at)
            && shape.is(&kept.shape)
        {
            match shown(kept.whole, bounds) {
                None => return Ok(None),
                Some(shown) if shown == kept.shown => {
                    return Ok(Some((kept.texture.clone(), shown)));
                }
                Some(_) => {}
            }
        }
        self.kept.remove(&at);
        let Some((whole, mut lines, rule)) = outline() else {
            return Ok(None);
        };
        let Some(shown) = shown(whole, bounds) else {
            return Ok(None);
        };
        let (x, y) = (shown.loc.x as f32, shown.loc.y as f32);
        for line in &mut lines {
            line[0] -= x;
            line[1] -= y;
            line[2] -= x;
            line[3] -= y;
        }
        // A frame not yet drawn may still read the coverage it had, so it
        // gets a texture of its own.
        let texture = crate::gpu::texture_of(
            renderer,
            "shape coverage",
            DrmFourcc::R8,
            (shown.size.w, shown.size.h),
        )?;
        let mask = Mask {
            lines: &lines,
            size: shown.size,
            rule,
        };
        rasterizer.rasterize(renderer, &texture, &[(mask, (0, 0).into())])?;
        self.kept.insert(
            at,
            Kept {
                shape: shape.owned(),
                whole,
                shown,
                texture: texture.clone(),
            },
        );
        Ok(Some((texture, shown)))
    }

    /// Lets go of what was not drawn since the last time.
    pub fn keep_drawn(&mut self) {
        let drawn = std::mem::take(&mut self.drawn);
        self.kept.retain(|at, _| drawn.contains(at));
    }

    pub(super) fn remove_node(&mut self, node: NodeId) {
        if !self.kept.is_empty() {
            self.kept.retain(|&(id, _), _| id != node);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use meridian_canvas::{FillRule, Path, Point};

    use super::*;
    use crate::gpu::testing::Gpu;

    fn square() -> Path {
        let at = |x, y| Point { x, y };
        Path {
            elements: vec![
                PathElement::Move(at(0.0, 0.0)),
                PathElement::Line(at(10.0, 0.0)),
                PathElement::Line(at(10.0, 10.0)),
                PathElement::Line(at(0.0, 10.0)),
                PathElement::Close,
            ],
            paint: Paint::Fill {
                rule: FillRule::NonZero,
                color: [1.0, 0.0, 0.0, 1.0],
            },
        }
    }

    #[test]
    fn coverage_is_kept_while_the_shape_and_what_shows_of_it_stay_the_same() {
        let mut gpu = Gpu::any().expect("a GPU");
        let mut rasterizer = Rasterizer::default();
        let mut shapes = Shapes::default();
        let node = (NodeId(NonZeroU32::new(1).expect("an id")), 0);
        let bounds = Rectangle::from_size((100, 100).into());
        let mut outlined = 0;
        let mut cover = |shapes: &mut Shapes, path: &Path, placed, bounds| {
            let shape = Shape::Path {
                elements: &path.elements,
                paint: &path.paint,
                placed,
            };
            shapes
                .coverage(
                    &mut gpu.renderer,
                    &mut rasterizer,
                    (node, shape),
                    bounds,
                    || {
                        outlined += 1;
                        super::super::path::outlined(path, placed)
                    },
                )
                .expect("rasterized")
                .expect("shown")
        };
        let path = square();
        let (first, shown) = cover(&mut shapes, &path, [2.0, 2.0, 0.25, 0.0], bounds);
        assert_eq!(shown, Rectangle::new((0, 0).into(), (21, 20).into()));

        let mut recoloured = square();
        recoloured.paint = Paint::Fill {
            rule: FillRule::NonZero,
            color: [0.0, 0.0, 1.0, 1.0],
        };
        let moved = Rectangle::new((-30, -5).into(), (100, 100).into());
        let (again, _) = cover(&mut shapes, &recoloured, [2.0, 2.0, 0.25, 0.0], moved);
        assert!(again.same(&first), "kept for another colour and place");

        let (shifted, _) = cover(&mut shapes, &path, [2.0, 2.0, 0.5, 0.0], bounds);
        assert!(
            !shifted.same(&first),
            "rasterized again a share of a pixel on"
        );
        assert_eq!(outlined, 2);

        shapes.keep_drawn();
        assert_eq!(shapes.kept.len(), 1);
        shapes.keep_drawn();
        assert!(shapes.kept.is_empty(), "let go once not drawn");
    }

    #[test]
    fn of_a_large_shape_only_what_shows_is_kept() {
        let whole = Rectangle::from_size((5000, 300).into());
        let bounds = Rectangle::new((1000, 0).into(), (800, 600).into());
        assert_eq!(
            shown(whole, bounds),
            Some(Rectangle::new((1000, 0).into(), (800, 300).into()))
        );
        let small = Rectangle::from_size((300, 300).into());
        assert_eq!(shown(small, bounds), None);
        assert_eq!(
            shown(small, Rectangle::new((200, 200).into(), (800, 600).into())),
            Some(small)
        );
    }
}
