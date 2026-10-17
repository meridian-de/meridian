//! What a frame showed, kept to tell what the next one changes: whether
//! only the pointer moved, and for the pacing log what changed and how.

use crate::render::{OutputElement, Painted};

#[derive(Default)]
pub(super) struct Picture {
    pub pointer: Vec<OutputElement>,
    pub rest: Vec<OutputElement>,
}

/// How many changes a line of the pacing log names at most.
const CHANGES_LOGGED: usize = 6;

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

    /// What differs from `before`, for the pacing log: each element by its
    /// kind and how it changed, or `none` when no element did.
    pub fn changes(&self, before: &Self) -> String {
        let mut changes = Vec::new();
        for (now, then) in [(&self.rest, &before.rest), (&self.pointer, &before.pointer)] {
            for element in now {
                let change = match then.iter().find(|old| old.id == element.id) {
                    None => "new",
                    Some(old) if old.content_count() != element.content_count() => "commit",
                    Some(old) if old.geometry != element.geometry => "moved",
                    Some(old) if old.alpha.to_bits() != element.alpha.to_bits() => "alpha",
                    Some(old) if !old.same_as(element) => "look",
                    Some(_) => continue,
                };
                changes.push(format!("{}:{change}", element.kind()));
            }
            for old in then
                .iter()
                .filter(|old| !now.iter().any(|element| element.id == old.id))
            {
                changes.push(format!("{}:gone", old.kind()));
            }
        }
        if changes.is_empty() {
            return "none".to_owned();
        }
        let more = changes.len().saturating_sub(CHANGES_LOGGED);
        changes.truncate(CHANGES_LOGGED);
        if more > 0 {
            changes.push(format!("+{more}"));
        }
        changes.join(",")
    }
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
            "solid:look,solid:new,solid:gone,solid:moved"
        );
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
