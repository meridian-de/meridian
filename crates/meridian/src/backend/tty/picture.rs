//! What a frame showed, kept to tell what the next one changes: whether
//! only the pointer moved, and for the pacing log what changed and how.

use std::collections::HashMap;

use meridian_vulkan::Texture;

use crate::{
    geometry::{Physical, Rectangle},
    render::{OutputElement, Painted},
    scene::{Drawn, Id},
};

#[derive(Default)]
pub(super) struct Picture {
    pub pointer: Vec<OutputElement>,
    pub rest: Vec<OutputElement>,
}

impl Picture {
    pub fn of(painted: &Painted) -> Self {
        let mut picture = Self::default();
        for (index, element) in painted.elements.iter().enumerate() {
            if painted.cursor.contains(&index) {
                picture.pointer.push(element.bare());
            } else {
                picture.rest.push(element.bare());
            }
        }
        picture
    }

    /// Whether the pointer alone moved or changed since `before`.
    pub fn pointer_only(&self, before: &Self) -> bool {
        unchanged(&self.rest, &before.rest) && !unchanged(&self.pointer, &before.pointer)
    }

    /// Whether nothing differs from `before`.
    pub fn same_as(&self, before: &Self) -> bool {
        unchanged(&self.rest, &before.rest) && unchanged(&self.pointer, &before.pointer)
    }

    /// What differs from `before`, for the pacing log: the elements by
    /// kind and how they changed, `kind:change*count:WxH+X+Y` with the
    /// place of the largest of them, in the order first met, or `none`
    /// when no element did.
    pub fn changes(&self, before: &Self) -> String {
        let mut changes: Vec<Change> = Vec::new();
        let mut add = |element: &OutputElement, change: &'static str| {
            let (kind, at) = (element.kind(), element.geometry);
            match changes
                .iter_mut()
                .find(|seen| seen.kind == kind && seen.change == change)
            {
                Some(seen) => {
                    seen.count += 1;
                    if pixels(at) > pixels(seen.largest) {
                        seen.largest = at;
                    }
                }
                None => changes.push(Change {
                    kind,
                    change,
                    count: 1,
                    largest: at,
                }),
            }
        };
        for (now, then) in [(&self.rest, &before.rest), (&self.pointer, &before.pointer)] {
            let (now_keys, then_keys) = (keyed(now), keyed(then));
            for (element, key) in now.iter().zip(&now_keys) {
                let old = then_keys
                    .iter()
                    .position(|old| old == key)
                    .map(|at| &then[at]);
                let change = match old {
                    None => "new",
                    Some(old) if old.content_count() != element.content_count() => "commit",
                    Some(old) if old.geometry != element.geometry => "moved",
                    Some(old) if old.alpha.to_bits() != element.alpha.to_bits() => "alpha",
                    Some(old) if !old.same_as(element) => "look",
                    Some(_) => continue,
                };
                add(element, change);
            }
            for (old, key) in then.iter().zip(&then_keys) {
                if !now_keys.contains(key) {
                    add(old, "gone");
                }
            }
        }
        if changes.is_empty() {
            return "none".to_owned();
        }
        changes
            .iter()
            .map(|change| {
                let at = change.largest;
                let count = if change.count > 1 {
                    format!("*{}", change.count)
                } else {
                    String::new()
                };
                format!(
                    "{}:{}{count}:{}x{}{:+}{:+}",
                    change.kind, change.change, at.size.w, at.size.h, at.loc.x, at.loc.y
                )
            })
            .collect::<Vec<_>>()
            .join(",")
    }
}

fn keyed(elements: &[OutputElement]) -> Vec<(Id, usize)> {
    let mut seen: HashMap<Id, usize> = HashMap::new();
    elements
        .iter()
        .map(|element| {
            let count = seen.entry(element.id).or_insert(0);
            *count += 1;
            (element.id, *count)
        })
        .collect()
}

/// Elements of one kind that changed one way since the frame before.
struct Change {
    kind: &'static str,
    change: &'static str,
    count: usize,
    largest: Rectangle<i32, Physical>,
}

fn pixels(rect: Rectangle<i32, Physical>) -> i64 {
    i64::from(rect.size.w) * i64::from(rect.size.h)
}

pub(super) fn unchanged(now: &[OutputElement], then: &[OutputElement]) -> bool {
    now.len() == then.len()
        && now.iter().zip(then).all(|(element, old)| {
            element.id == old.id
                && element.same_as(old)
                && element.content_count() == old.content_count()
        })
}

pub(super) fn drew(elements: &[OutputElement]) -> String {
    let shown: Vec<String> = elements
        .iter()
        .map(|element| {
            let opaque = element
                .opaque
                .iter()
                .any(|region| region.contains_rect(element.geometry));
            format!(
                "{}:drawn{}",
                element.kind(),
                if opaque { ":opaque" } else { "" }
            )
        })
        .collect();
    shown.join(",")
}

fn areas(drawn: &Drawn<'_, Texture>) -> String {
    let pixels = |rects: &[Rectangle<i32, Physical>]| -> i64 {
        rects
            .iter()
            .map(|rect| i64::from(rect.size.w) * i64::from(rect.size.h))
            .sum()
    };
    let mut kinds: Vec<(&str, i64)> = vec![("clear", pixels(&drawn.clear))];
    for (element, rects) in &drawn.draws {
        let kind = element.kind();
        match kinds.iter_mut().find(|(seen, _)| *seen == kind) {
            Some((_, sum)) => *sum += pixels(rects),
            None => kinds.push((kind, pixels(rects))),
        }
    }
    kinds.retain(|&(_, sum)| sum > 0);
    kinds.sort_by_key(|&(_, sum)| std::cmp::Reverse(sum));
    kinds
        .iter()
        .map(|(kind, sum)| format!("{kind}:{}", sum / 1000))
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn logged(drawn: &Drawn<'_, Texture>) -> (String, String) {
    (areas(drawn), largest(drawn))
}

fn largest(drawn: &Drawn<'_, Texture>) -> String {
    const TOLD: usize = 8;
    let mut drew: Vec<(i64, &OutputElement)> = drawn
        .draws
        .iter()
        .map(|(element, rects)| {
            let pixels = rects
                .iter()
                .map(|rect| i64::from(rect.size.w) * i64::from(rect.size.h))
                .sum();
            (pixels, *element)
        })
        .filter(|&(pixels, _)| pixels >= 1000)
        .collect();
    drew.sort_by_key(|&(pixels, _)| std::cmp::Reverse(pixels));
    drew.iter()
        .take(TOLD)
        .map(|(pixels, element)| {
            let at = element.geometry;
            format!(
                "{}:{}:{}x{}{:+}{:+}",
                element.kind(),
                pixels / 1000,
                at.size.w,
                at.size.h,
                at.loc.x,
                at.loc.y
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use crate::geometry::Rectangle;

    use super::*;
    use crate::scene::{Draw, Element, Id};

    fn solid(id: Id, x: i32, color: f32) -> OutputElement {
        Element::new(
            id,
            Rectangle::new((x, 0).into(), (10, 10).into()),
            Draw::Solid([color, 0.0, 0.0, 1.0]),
        )
    }

    #[test]
    fn the_log_names_what_changed_between_two_frames() {
        let (game, bar, gone, cursor) = (Id::new(), Id::new(), Id::new(), Id::new());
        let before = Picture {
            pointer: vec![solid(cursor, 0, 1.0)],
            rest: vec![solid(game, 0, 1.0), solid(bar, 0, 1.0), solid(gone, 0, 1.0)],
        };
        assert_eq!(before.changes(&before), "none");
        assert!(before.same_as(&before));
        let after = Picture {
            pointer: vec![solid(cursor, 5, 1.0)],
            rest: vec![
                solid(game, 0, 0.5),
                solid(bar, 0, 1.0),
                solid(Id::new(), 0, 1.0),
            ],
        };
        assert_eq!(
            after.changes(&before),
            "solid:look:10x10+0+0,solid:new:10x10+0+0,solid:gone:10x10+0+0,solid:moved:10x10+5+0"
        );
    }

    #[test]
    fn the_log_counts_elements_that_changed_alike_and_places_the_largest() {
        let (small, large) = (Id::new(), Id::new());
        let at = |id, size| {
            Element::new(
                id,
                Rectangle::new((0, 0).into(), (size, size).into()),
                Draw::Solid([1.0, 0.0, 0.0, 1.0]),
            )
        };
        let before = Picture::default();
        let after = Picture {
            pointer: Vec::new(),
            rest: vec![at(small, 4), at(large, 30)],
        };
        assert_eq!(after.changes(&before), "solid:new*2:30x30+0+0");
    }

    #[test]
    fn elements_drawn_under_one_id_are_each_told_against_their_own() {
        let canvas = Id::new();
        let before = Picture {
            pointer: Vec::new(),
            rest: vec![solid(canvas, 0, 1.0), solid(canvas, 20, 0.5)],
        };
        assert_eq!(before.changes(&before), "none");
        let after = Picture {
            pointer: Vec::new(),
            rest: vec![solid(canvas, 0, 1.0), solid(canvas, 30, 0.5)],
        };
        assert_eq!(after.changes(&before), "solid:moved:10x10+30+0");
    }

    #[test]
    fn a_pointer_that_alone_moved_is_told_apart() {
        let (window, cursor) = (Id::new(), Id::new());
        let before = Picture {
            pointer: vec![solid(cursor, 0, 1.0)],
            rest: vec![solid(window, 0, 1.0)],
        };
        let moved = Picture {
            pointer: vec![solid(cursor, 3, 1.0)],
            rest: vec![solid(window, 0, 1.0)],
        };
        assert!(moved.pointer_only(&before));
        let both = Picture {
            pointer: vec![solid(cursor, 3, 1.0)],
            rest: vec![solid(window, 1, 1.0)],
        };
        assert!(!both.pointer_only(&before));
        assert!(!before.pointer_only(&before));
    }
}
