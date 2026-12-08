//! What changed on an output since the frame its buffer last showed, from
//! comparing the elements drawn then with those drawn now.
//!
//! Damage comes from the draw data itself, not from elements saying they
//! changed: an element drawn differently in any way damages where it was
//! and where it is. Content that changes in place, a client drawing into
//! the same buffer, damages only where its history says it changed.

use std::{
    collections::{HashMap, VecDeque},
    hash::{BuildHasherDefault, Hasher},
    ops::Range,
};

use crate::geometry::{Physical, Rectangle, Size};

use super::{Element, Held, Id, Image};

/// The most frames back a buffer's age is followed; an older buffer is
/// drawn whole.
const KEPT_FRAMES: usize = 4;
const MAX_RECTS: usize = 32;
const MAX_RECTS_SORTED: usize = MAX_RECTS * 8;
/// Past this many opaque rectangles in a frame, or this many pieces of the
/// output left uncovered by them, nothing more is culled: each element
/// after is looked at against every piece, and each opaque rectangle cuts
/// them up further. Culling only saves drawing, so stopping is safe, and
/// it stops at the same point every frame.
const MAX_OPAQUE_RECTS: usize = 64;
const MAX_UNCOVERED: usize = 256;

type Rect = Rectangle<i32, Physical>;

type Key = (Id, u32);

#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    fn write_u32(&mut self, value: u32) {
        self.write_u64(u64::from(value));
    }
}

type Map<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;

#[derive(Debug)]
struct Shown {
    at: usize,
    key: Key,
    count: Option<u64>,
    visible: Range<usize>,
}

/// Follows what an output showed from frame to frame, keeping each
/// frame's elements by reference during comparison, avoiding copies. What
/// they hold for the GPU goes with the frame planned: a client's buffer
/// kept here would stay its client's to wait for while nothing is drawn.
#[derive(Debug)]
pub struct Tracker<T> {
    last: Vec<Element<T>>,
    shown: Vec<Shown>,
    visible_pool: Vec<Rect>,
    by_key: Map<Key, usize>,
    last_opaque: Vec<Rect>,
    frames: VecDeque<Vec<Rect>>,
    slots: Vec<Option<Vec<Rect>>>,
    size: Option<Size<i32, Physical>>,
    clear: Option<[u32; 4]>,
    instances: Map<Id, u32>,
    next_shown: Vec<Shown>,
    opaque_scratch: Vec<Rect>,
    uncovered_scratch: Vec<Rect>,
    subtract_scratch: Vec<Rect>,
    visible_scratch: Vec<Rect>,
    was_scratch: Vec<Option<usize>>,
    showing_scratch: Vec<bool>,
}

impl<T> Default for Tracker<T> {
    fn default() -> Self {
        Self {
            last: Vec::new(),
            shown: Vec::new(),
            visible_pool: Vec::new(),
            by_key: Map::default(),
            last_opaque: Vec::new(),
            frames: VecDeque::new(),
            slots: Vec::new(),
            size: None,
            clear: None,
            instances: Map::default(),
            next_shown: Vec::new(),
            opaque_scratch: Vec::new(),
            uncovered_scratch: Vec::new(),
            subtract_scratch: Vec::new(),
            visible_scratch: Vec::new(),
            was_scratch: Vec::new(),
            showing_scratch: Vec::new(),
        }
    }
}

/// What a frame draws: the damage, and over it each element to draw,
/// bottom first, with the rectangles it is drawn over; the clear color
/// under the rectangles no element covers opaque; and what those elements
/// hold for the GPU, to hand to the frame drawing them.
#[derive(Debug)]
pub struct Drawn<'a, T> {
    pub damage: Vec<Rect>,
    pub draws: Vec<(&'a Element<T>, Vec<Rect>)>,
    pub clear: Vec<Rect>,
    pub held: Vec<Held>,
}

impl<T> Drawn<'_, T> {
    pub fn is_empty(&self) -> bool {
        self.damage.is_empty()
    }
}

impl<T> Tracker<T> {
    /// The elements of the last frame planned, topmost first.
    pub fn elements(&self) -> &[Element<T>] {
        &self.last
    }

    /// What changed in the last frame drawn, against the one before.
    pub fn last_damage(&self) -> Option<&[Rect]> {
        self.frames.front().map(Vec::as_slice)
    }
}

impl<T: Image> Tracker<T> {
    /// Forgets what was drawn, so the next frame draws everything: for a
    /// frame that failed to draw after it was planned.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Plans a frame of `elements`, topmost first, on an output `size`
    /// large whose buffer showed what was drawn `age` frames ago (none for
    /// a buffer never drawn into), cleared to `clear` where nothing is.
    /// The elements are kept to compare the next frame with.
    pub fn frame(
        &mut self,
        elements: Vec<Element<T>>,
        size: Size<i32, Physical>,
        age: usize,
        clear: [f32; 4],
    ) -> Drawn<'_, T> {
        self.plan(elements, size, age, clear, true)
    }

    /// The same, but nothing to draw when nothing changed since the last
    /// frame, however far behind that buffer is: for a display showing
    /// the last frame already.
    pub fn changed_frame(
        &mut self,
        elements: Vec<Element<T>>,
        size: Size<i32, Physical>,
        age: usize,
        clear: [f32; 4],
    ) -> Drawn<'_, T> {
        self.plan(elements, size, age, clear, false)
    }

    /// Plans a frame into swapchain `slot` (with `fresh` true when the slot
    /// holds no valid frame yet), replaying only the damage accumulated for
    /// that slot even when it sat unused for more than `KEPT_FRAMES` frames.
    pub fn slot_frame(
        &mut self,
        elements: Vec<Element<T>>,
        size: Size<i32, Physical>,
        slot: usize,
        fresh: bool,
        clear: [f32; 4],
    ) -> Drawn<'_, T> {
        self.plan_slot(elements, size, slot, fresh, clear, true)
    }

    /// Like [`Self::slot_frame`], returning nothing when nothing changed
    /// since the last frame.
    pub fn changed_slot_frame(
        &mut self,
        elements: Vec<Element<T>>,
        size: Size<i32, Physical>,
        slot: usize,
        fresh: bool,
        clear: [f32; 4],
    ) -> Drawn<'_, T> {
        self.plan_slot(elements, size, slot, fresh, clear, false)
    }

    fn plan_slot(
        &mut self,
        elements: Vec<Element<T>>,
        size: Size<i32, Physical>,
        slot: usize,
        fresh: bool,
        clear: [f32; 4],
        catch_up: bool,
    ) -> Drawn<'_, T> {
        let output = Rect::from_size(size);
        let mut damage = self.compared(&elements, output);
        let clear_bits = clear.map(f32::to_bits);
        if self.size != Some(size) || self.clear != Some(clear_bits) {
            damage = vec![output];
            self.slots.clear();
        }
        damage.retain_mut(|rect| rect.intersection(output).map(|on| *rect = on).is_some());
        if self.slots.len() <= slot {
            self.slots.resize_with(slot + 1, || None);
        }
        let total = if damage.is_empty() && !catch_up {
            Vec::new()
        } else if fresh {
            vec![output]
        } else if let Some(pending) = &self.slots[slot] {
            shaped(
                damage
                    .iter()
                    .copied()
                    .chain(pending.iter().copied())
                    .collect(),
                output,
            )
        } else {
            vec![output]
        };

        let held = self.commit_frame(elements, size, clear_bits);
        if total.is_empty() {
            return Drawn {
                damage: total,
                draws: Vec::new(),
                clear: Vec::new(),
                held: Vec::new(),
            };
        }
        for (other, pending) in self.slots.iter_mut().enumerate() {
            if other == slot {
                *pending = Some(Vec::new());
            } else if let Some(rects) = pending {
                rects.extend_from_slice(&damage);
                *rects = shaped(std::mem::take(rects), output);
            }
        }
        self.frames.push_front(damage);
        self.frames.truncate(KEPT_FRAMES);
        self.finish_drawn(total, held)
    }

    fn plan(
        &mut self,
        elements: Vec<Element<T>>,
        size: Size<i32, Physical>,
        age: usize,
        clear: [f32; 4],
        catch_up: bool,
    ) -> Drawn<'_, T> {
        let output = Rect::from_size(size);
        let mut damage = self.compared(&elements, output);
        let clear_bits = clear.map(f32::to_bits);
        if self.size != Some(size) || self.clear != Some(clear_bits) {
            damage = vec![output];
        }
        damage.retain_mut(|rect| rect.intersection(output).map(|on| *rect = on).is_some());
        let total = if damage.is_empty() && !catch_up {
            Vec::new()
        } else if age == 0 || self.frames.len() + 1 < age {
            vec![output]
        } else {
            let older = self.frames.iter().take(age - 1).flatten().copied();
            shaped(damage.iter().copied().chain(older).collect(), output)
        };

        let held = self.commit_frame(elements, size, clear_bits);
        if total.is_empty() {
            return Drawn {
                damage: total,
                draws: Vec::new(),
                clear: Vec::new(),
                held: Vec::new(),
            };
        }
        self.frames.push_front(damage);
        self.frames.truncate(KEPT_FRAMES);
        self.finish_drawn(total, held)
    }

    fn commit_frame(
        &mut self,
        elements: Vec<Element<T>>,
        size: Size<i32, Physical>,
        clear_bits: [u32; 4],
    ) -> Vec<Option<Held>> {
        self.size = Some(size);
        self.clear = Some(clear_bits);
        std::mem::swap(&mut self.last_opaque, &mut self.opaque_scratch);
        self.last = elements;
        let held = self
            .last
            .iter_mut()
            .map(|element| element.held.take())
            .collect();
        std::mem::swap(&mut self.shown, &mut self.next_shown);
        self.by_key.clear();
        self.by_key.extend(
            self.shown
                .iter()
                .enumerate()
                .map(|(rank, shown)| (shown.key, rank)),
        );
        held
    }

    fn finish_drawn(&mut self, total: Vec<Rect>, mut held: Vec<Option<Held>>) -> Drawn<'_, T> {
        let draws: Vec<_> = self
            .shown
            .iter()
            .rev()
            .filter_map(|shown| {
                let over = intersected(&total, &self.visible_pool[shown.visible.clone()]);
                (!over.is_empty()).then_some((shown.at, over))
            })
            .collect();
        let mut clear = total.clone();
        Rect::subtract_rects_into(
            &mut clear,
            &mut self.subtract_scratch,
            self.last_opaque.iter().copied(),
        );
        let last = &self.last;
        Drawn {
            damage: total,
            held: draws
                .iter()
                .filter_map(|(at, _)| held[*at].take())
                .collect(),
            draws: draws
                .into_iter()
                .map(|(at, over)| (&last[at], over))
                .collect(),
            clear,
        }
    }

    fn element_visible(
        &mut self,
        on: Rect,
        hole: Option<Rect>,
        culling: bool,
    ) -> Option<Range<usize>> {
        self.visible_scratch.clear();
        if culling && !self.opaque_scratch.is_empty() {
            self.visible_scratch.extend(
                self.uncovered_scratch
                    .iter()
                    .filter_map(|rect| rect.intersection(on)),
            );
        } else {
            self.visible_scratch.push(on);
        }
        if let Some(hole) = hole {
            Rect::subtract_rects_into(
                &mut self.visible_scratch,
                &mut self.subtract_scratch,
                [hole],
            );
        }
        if self.visible_scratch.is_empty() {
            return None;
        }
        let start = self.visible_pool.len();
        self.visible_pool.extend_from_slice(&self.visible_scratch);
        Some(start..self.visible_pool.len())
    }

    fn compared(&mut self, elements: &[Element<T>], output: Rect) -> Vec<Rect> {
        let mut damage = Vec::new();
        self.visible_pool.clear();
        self.next_shown.clear();
        self.opaque_scratch.clear();
        self.uncovered_scratch.clear();
        self.uncovered_scratch.push(output);
        self.was_scratch.clear();
        self.instances.clear();
        let mut culling = true;
        for (at, element) in elements.iter().enumerate() {
            if self.uncovered_scratch.is_empty() {
                break;
            }
            let instance = self.instances.entry(element.id).or_insert(0);
            let key = (element.id, *instance);
            *instance += 1;
            let Some(area) = element.area() else {
                continue;
            };
            let Some(on) = area.intersection(output) else {
                continue;
            };
            let Some(visible) = self.element_visible(on, element.hole, culling) else {
                continue;
            };
            let count = count_of(element);
            let rank = self.by_key.get(&key).copied();
            match rank.map(|rank| (&self.shown[rank], &self.last[self.shown[rank].at])) {
                Some((kept, before)) if element.same_as(before) => {
                    if count != kept.count {
                        damage.extend(
                            kept.count
                                .and_then(|count| element.content_damage(count))
                                .unwrap_or_else(|| vec![area]),
                        );
                    }
                }
                Some((_, before)) => {
                    damage.extend([Some(area), before.area()].into_iter().flatten());
                }
                None => damage.push(area),
            }
            if culling && !element.opaque.is_empty() {
                let added_from = self.opaque_scratch.len();
                self.opaque_scratch.extend(
                    element
                        .opaque
                        .iter()
                        .filter_map(|rect| rect.intersection(on)),
                );
                if self.opaque_scratch.len() > added_from {
                    Rect::subtract_rects_into(
                        &mut self.uncovered_scratch,
                        &mut self.subtract_scratch,
                        self.opaque_scratch[added_from..].iter().copied(),
                    );
                }
                culling = self.opaque_scratch.len() < MAX_OPAQUE_RECTS
                    && self.uncovered_scratch.len() <= MAX_UNCOVERED;
            }
            self.was_scratch.push(rank);
            self.next_shown.push(Shown {
                at,
                key,
                count,
                visible,
            });
        }
        damage.extend(reordered(&self.was_scratch, elements, &self.next_shown));
        self.showing_scratch.clear();
        self.showing_scratch.resize(self.shown.len(), false);
        for rank in self.was_scratch.iter().flatten() {
            self.showing_scratch[*rank] = true;
        }
        damage.extend(
            self.shown
                .iter()
                .zip(self.showing_scratch.iter().copied())
                .filter(|(_, showing)| !showing)
                .filter_map(|(gone, _)| self.last[gone.at].area()),
        );
        self.visible_scratch.clear();
        self.visible_scratch.extend_from_slice(&self.last_opaque);
        Rect::subtract_rects_into(
            &mut self.visible_scratch,
            &mut self.subtract_scratch,
            self.opaque_scratch.iter().copied(),
        );
        damage.extend_from_slice(&self.visible_scratch);
        damage
    }
}

fn reordered<T>(was: &[Option<usize>], elements: &[Element<T>], shown: &[Shown]) -> Vec<Rect> {
    // Kept in order, as nearly every frame is: nothing swapped.
    if was.iter().flatten().is_sorted() {
        return Vec::new();
    }
    if was.iter().flatten().count() > MAX_RECTS_SORTED {
        return around_swapped(was, elements, shown).into_iter().collect();
    }
    let mut damage = Vec::new();
    for (above, top) in shown.iter().enumerate() {
        let Some(top_was) = was[above] else {
            continue;
        };
        for (below, under) in shown.iter().enumerate().skip(above + 1) {
            if was[below].is_some_and(|under_was| under_was < top_was)
                && let (Some(top), Some(under)) =
                    (elements[top.at].area(), elements[under.at].area())
                && let Some(overlap) = top.intersection(under)
            {
                damage.push(overlap);
            }
        }
    }
    damage
}

fn around_swapped<T>(
    was: &[Option<usize>],
    elements: &[Element<T>],
    shown: &[Shown],
) -> Option<Rect> {
    let mut min_after = usize::MAX;
    let mut around: Option<Rect> = None;
    for (element, was) in shown.iter().zip(was).rev() {
        let Some(was) = *was else {
            continue;
        };
        if min_after < was
            && let Some(area) = elements[element.at].area()
        {
            around = Some(around.map_or(area, |around| around.merge(area)));
        }
        min_after = min_after.min(was);
    }
    around
}

fn count_of<T: Image>(element: &Element<T>) -> Option<u64> {
    Some(element.draw.sampled()?.content.as_ref()?.count)
}

fn intersected(a: &[Rect], b: &[Rect]) -> Vec<Rect> {
    a.iter()
        .flat_map(|a| b.iter().filter_map(move |b| a.intersection(*b)))
        .collect()
}

fn shaped(mut rects: Vec<Rect>, output: Rect) -> Vec<Rect> {
    rects.retain_mut(|rect| match rect.intersection(output) {
        Some(on) => {
            *rect = on;
            true
        }
        None => false,
    });
    if rects.len() > MAX_RECTS_SORTED {
        let around = rects.into_iter().reduce(Rect::merge).unwrap_or(output);
        return vec![around];
    }
    rects.sort_by_key(|rect| std::cmp::Reverse(rect.size.w * rect.size.h));
    let mut kept: Vec<Rect> = Vec::with_capacity(rects.len());
    for rect in rects {
        if !kept.iter().any(|bigger| bigger.contains_rect(rect)) {
            kept.push(rect);
        }
    }
    if kept.len() > MAX_RECTS {
        let around = kept.iter().copied().reduce(Rect::merge).unwrap_or(output);
        return vec![around];
    }
    // Apart, as each is drawn over on its own: where two overlapped, what is
    // translucent would be blended in twice.
    let mut apart: Vec<Rect> = Vec::with_capacity(kept.len());
    let mut piece = Vec::new();
    let mut scratch = Vec::new();
    for rect in kept {
        piece.clear();
        piece.push(rect);
        Rect::subtract_rects_into(&mut piece, &mut scratch, apart.iter().copied());
        apart.extend_from_slice(&piece);
    }
    apart
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use crate::geometry::{Buffer, Point};

    use super::*;
    use crate::scene::{
        Content, Draw, History, Sampled, Transform,
        tests::{Picture, rect, texture},
    };

    const SIZE: (i32, i32) = (100, 100);
    const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

    fn solid(id: Id, geometry: Rect, color: f32) -> Element<Picture> {
        Element::new(id, geometry, Draw::Solid([color, 0.0, 0.0, 1.0]))
    }

    fn opaque(mut element: Element<Picture>) -> Element<Picture> {
        element.opaque = vec![element.geometry];
        element
    }

    fn frame(tracker: &mut Tracker<Picture>, elements: &[Element<Picture>]) -> Vec<Rect> {
        tracker
            .frame(elements.to_vec(), Size::from(SIZE), 1, CLEAR)
            .damage
    }

    fn whole() -> Vec<Rect> {
        vec![rect(0, 0, 100, 100)]
    }

    #[test]
    fn the_first_frame_and_an_unknown_buffer_draw_everything() {
        let mut tracker = Tracker::default();
        let element = solid(Id::new(), rect(10, 10, 10, 10), 1.0);
        assert_eq!(frame(&mut tracker, std::slice::from_ref(&element)), whole());
        let drawn = tracker.frame(vec![element], Size::from(SIZE), 0, CLEAR);
        assert_eq!(drawn.damage, whole());
    }

    #[test]
    fn nothing_changed_draws_nothing() {
        let mut tracker = Tracker::default();
        let elements = [solid(Id::new(), rect(10, 10, 10, 10), 1.0)];
        frame(&mut tracker, &elements);
        let drawn = tracker.frame(elements.to_vec(), Size::from(SIZE), 1, CLEAR);
        assert!(drawn.is_empty());
        assert!(drawn.draws.is_empty());
    }

    #[test]
    fn an_element_drawn_differently_damages_where_it_is_without_saying_so() {
        let mut tracker = Tracker::default();
        let id = Id::new();
        frame(&mut tracker, &[solid(id, rect(10, 10, 10, 10), 1.0)]);
        assert_eq!(
            frame(&mut tracker, &[solid(id, rect(10, 10, 10, 10), 0.5)]),
            vec![rect(10, 10, 10, 10)]
        );
        let mut faded = solid(id, rect(10, 10, 10, 10), 0.5);
        faded.alpha = 0.9;
        assert_eq!(frame(&mut tracker, &[faded]), vec![rect(10, 10, 10, 10)]);
    }

    #[test]
    fn a_moved_element_damages_where_it_was_and_where_it_is() {
        let mut tracker = Tracker::default();
        let id = Id::new();
        frame(&mut tracker, &[solid(id, rect(10, 10, 10, 10), 1.0)]);
        let mut damage = frame(&mut tracker, &[solid(id, rect(50, 50, 10, 10), 1.0)]);
        damage.sort_by_key(|rect| rect.loc.x);
        assert_eq!(damage, vec![rect(10, 10, 10, 10), rect(50, 50, 10, 10)]);
    }

    #[test]
    fn an_element_gone_damages_where_it_was() {
        let mut tracker = Tracker::default();
        let (a, b) = (Id::new(), Id::new());
        frame(
            &mut tracker,
            &[
                solid(a, rect(10, 10, 10, 10), 1.0),
                solid(b, rect(60, 60, 5, 5), 1.0),
            ],
        );
        assert_eq!(
            frame(&mut tracker, &[solid(a, rect(10, 10, 10, 10), 1.0)]),
            vec![rect(60, 60, 5, 5)]
        );
    }

    #[test]
    fn content_drawn_into_in_place_damages_only_where_it_changed() {
        let mut tracker = Tracker::default();
        let id = Id::new();
        let history = Rc::new(History::default());
        history.changed(vec![]);
        let image = Picture(1, (40, 40));
        let element = |history: &Rc<History>| {
            Element::new(
                id,
                rect(0, 0, 40, 40),
                texture(image.clone(), Some(Content::of(history))),
            )
        };
        frame(&mut tracker, &[element(&history)]);
        history.changed(vec![Rectangle::<i32, Buffer>::new(
            Point::from((5, 5)),
            Size::from((2, 3)),
        )]);
        assert_eq!(
            frame(&mut tracker, &[element(&history)]),
            vec![rect(5, 5, 2, 3)]
        );
        for _ in 0..20 {
            history.changed(vec![]);
        }
        assert_eq!(
            frame(&mut tracker, &[element(&history)]),
            vec![rect(0, 0, 40, 40)],
            "changes longer ago than kept damage all of it"
        );
    }

    #[test]
    fn content_changed_damages_as_far_round_as_the_element_reaches() {
        let mut tracker = Tracker::default();
        let id = Id::new();
        let history = Rc::new(History::default());
        history.changed(vec![]);
        let image = Picture(1, (40, 40));
        let element = |history: &Rc<History>| {
            let mut element = Element::new(
                id,
                rect(0, 0, 40, 40),
                texture(image.clone(), Some(Content::of(history))),
            );
            element.reach = 4;
            element
        };
        frame(&mut tracker, &[element(&history)]);
        history.changed(vec![Rectangle::<i32, Buffer>::new(
            Point::from((10, 2)),
            Size::from((2, 3)),
        )]);
        assert_eq!(
            frame(&mut tracker, &[element(&history)]),
            vec![rect(6, 0, 10, 9)],
            "grown by the reach, within the element"
        );
    }

    #[test]
    fn content_changed_just_outside_what_is_sampled_still_damages_within_reach() {
        let mut tracker = Tracker::default();
        let id = Id::new();
        let history = Rc::new(History::default());
        history.changed(vec![]);
        let image = Picture(1, (60, 60));
        let element = |history: &Rc<History>| {
            let mut element = Element::new(
                id,
                rect(10, 10, 40, 40),
                Draw::Texture(Sampled {
                    image: image.clone(),
                    src: Rectangle::new(Point::from((10.0, 10.0)), Size::from((40.0, 40.0))),
                    transform: Transform::Normal,
                    content: Some(Content::of(history)),
                }),
            );
            element.reach = 6;
            element
        };
        frame(&mut tracker, &[element(&history)]);
        history.changed(vec![Rectangle::<i32, Buffer>::new(
            Point::from((6, 20)),
            Size::from((2, 4)),
        )]);
        assert_eq!(
            frame(&mut tracker, &[element(&history)]),
            vec![rect(10, 14, 4, 16)]
        );
    }

    #[test]
    fn a_surface_handing_over_another_buffer_damages_only_where_it_said() {
        let mut tracker = Tracker::default();
        let id = Id::new();
        let history = Rc::new(History::default());
        history.changed(vec![]);
        let element = |image: Picture, content: Content| {
            Element::new(id, rect(0, 0, 40, 40), texture(image, Some(content)))
        };
        frame(
            &mut tracker,
            &[element(Picture(1, (40, 40)), Content::of_surface(&history))],
        );
        history.changed(vec![Rectangle::<i32, Buffer>::new(
            Point::from((5, 5)),
            Size::from((2, 3)),
        )]);
        assert_eq!(
            frame(
                &mut tracker,
                &[element(Picture(2, (40, 40)), Content::of_surface(&history))]
            ),
            vec![rect(5, 5, 2, 3)]
        );
        history.changed(vec![]);
        assert_eq!(
            frame(
                &mut tracker,
                &[element(Picture(3, (40, 40)), Content::of(&history))]
            ),
            vec![rect(0, 0, 40, 40)],
            "a picture drawn anew elsewhere damages all of it"
        );
    }

    #[test]
    fn what_is_hidden_under_an_opaque_element_is_not_drawn_nor_damages() {
        let mut tracker = Tracker::default();
        let (top, under) = (Id::new(), Id::new());
        let cover = opaque(solid(top, rect(0, 0, 50, 50), 1.0));
        frame(
            &mut tracker,
            &[cover.clone(), solid(under, rect(10, 10, 10, 10), 1.0)],
        );
        assert!(
            frame(
                &mut tracker,
                &[cover.clone(), solid(under, rect(10, 10, 10, 10), 0.2)]
            )
            .is_empty()
        );
        let alone = [cover];
        let drawn = tracker.frame(alone.to_vec(), Size::from(SIZE), 0, CLEAR);
        assert_eq!(drawn.draws.len(), 1);
        assert!(
            drawn
                .clear
                .iter()
                .all(|rect| rect.intersection(rect_cover()).is_none())
        );
    }

    fn rect_cover() -> Rect {
        rect(0, 0, 50, 50)
    }

    #[test]
    fn an_opaque_element_gone_uncovers_what_it_hid() {
        let mut tracker = Tracker::default();
        let (top, under) = (Id::new(), Id::new());
        let below = solid(under, rect(10, 10, 10, 10), 1.0);
        frame(
            &mut tracker,
            &[opaque(solid(top, rect(0, 0, 50, 50), 1.0)), below.clone()],
        );
        let damage = frame(&mut tracker, &[below]);
        assert_eq!(damage, vec![rect(0, 0, 50, 50)]);
    }

    #[test]
    fn two_overlapping_elements_swapped_damage_only_where_they_overlap() {
        let mut tracker = Tracker::default();
        let (a, b, far) = (Id::new(), Id::new(), Id::new());
        let first = solid(a, rect(0, 0, 30, 30), 1.0);
        let second = solid(b, rect(20, 20, 30, 30), 0.5);
        let away = solid(far, rect(80, 80, 10, 10), 0.1);
        frame(&mut tracker, &[first.clone(), second.clone(), away.clone()]);
        assert_eq!(
            frame(&mut tracker, &[second, first, away]),
            vec![rect(20, 20, 10, 10)]
        );
    }

    #[test]
    fn an_element_added_on_top_leaves_those_under_it_alone() {
        let mut tracker = Tracker::default();
        let (a, b) = (Id::new(), Id::new());
        let under = solid(a, rect(0, 0, 60, 60), 1.0);
        frame(&mut tracker, std::slice::from_ref(&under));
        assert_eq!(
            frame(&mut tracker, &[solid(b, rect(70, 70, 10, 10), 1.0), under]),
            vec![rect(70, 70, 10, 10)]
        );
    }

    #[test]
    fn a_frame_changing_nothing_leaves_an_old_buffer_behind_until_one_does() {
        let mut tracker = Tracker::default();
        let id = Id::new();
        frame(&mut tracker, &[solid(id, rect(0, 0, 10, 10), 1.0)]);
        let moved = [solid(id, rect(20, 0, 10, 10), 1.0)];
        frame(&mut tracker, &moved);
        let same = tracker.changed_frame(moved.to_vec(), Size::from(SIZE), 2, CLEAR);
        assert_eq!(same.damage, [], "drawn though nothing changed");
        let again = [solid(id, rect(40, 0, 10, 10), 1.0)];
        let mut damage = tracker
            .changed_frame(again.to_vec(), Size::from(SIZE), 2, CLEAR)
            .damage;
        damage.sort_by_key(|rect| rect.loc.x);
        assert_eq!(
            damage,
            vec![rect(0, 0, 10, 10), rect(20, 0, 10, 10), rect(40, 0, 10, 10)]
        );
    }

    #[test]
    fn an_old_buffer_gets_the_damage_of_every_frame_since_it_showed() {
        let mut tracker = Tracker::default();
        let id = Id::new();
        frame(&mut tracker, &[solid(id, rect(0, 0, 10, 10), 1.0)]);
        frame(&mut tracker, &[solid(id, rect(20, 0, 10, 10), 1.0)]);
        let last = [solid(id, rect(40, 0, 10, 10), 1.0)];
        let drawn = tracker.frame(last.to_vec(), Size::from(SIZE), 2, CLEAR);
        let mut damage = drawn.damage;
        damage.sort_by_key(|rect| rect.loc.x);
        assert_eq!(
            damage,
            vec![rect(0, 0, 10, 10), rect(20, 0, 10, 10), rect(40, 0, 10, 10)]
        );
        let drawn = tracker.frame(last.to_vec(), Size::from(SIZE), 9, CLEAR);
        assert_eq!(drawn.damage, whole(), "older than kept");
    }

    #[test]
    fn a_new_size_or_clear_colour_draws_everything() {
        let mut tracker = Tracker::default();
        let elements = [solid(Id::new(), rect(0, 0, 10, 10), 1.0)];
        frame(&mut tracker, &elements);
        let drawn = tracker.frame(elements.to_vec(), Size::from(SIZE), 1, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(drawn.damage, whole());
        let drawn = tracker.frame(
            elements.to_vec(),
            Size::from((50, 50)),
            1,
            [1.0, 1.0, 1.0, 1.0],
        );
        assert_eq!(drawn.damage, vec![rect(0, 0, 50, 50)]);
    }

    #[test]
    fn each_element_is_drawn_bottom_first_only_where_damaged_and_visible() {
        let mut tracker = Tracker::default();
        let (top, under) = (Id::new(), Id::new());
        let cover = opaque(solid(top, rect(0, 0, 50, 100), 1.0));
        let below = solid(under, rect(0, 0, 100, 100), 0.5);
        let both = [cover, below];
        let drawn = tracker.frame(both.to_vec(), Size::from(SIZE), 0, CLEAR);
        assert_eq!(drawn.draws.len(), 2);
        assert_eq!(drawn.draws[0].0.id, under);
        assert_eq!(drawn.draws[0].1, vec![rect(50, 0, 50, 100)]);
        assert_eq!(drawn.draws[1].0.id, top);
    }

    #[test]
    fn an_element_with_a_hole_is_drawn_only_around_it() {
        let mut tracker = Tracker::default();
        let mut rim = solid(Id::new(), rect(0, 0, 100, 100), 1.0);
        rim.hole = Some(rect(10, 10, 80, 80));
        let drawn = tracker.frame(vec![rim], Size::from(SIZE), 0, CLEAR);
        let (_, rects) = &drawn.draws[0];
        let covered: i32 = rects.iter().map(|rect| rect.size.w * rect.size.h).sum();
        assert_eq!(covered, 100 * 100 - 80 * 80, "{rects:?}");
        assert!(
            rects
                .iter()
                .all(|drawn| drawn.intersection(rect(10, 10, 80, 80)).is_none())
        );
    }

    #[test]
    fn the_same_element_drawn_twice_is_followed_as_two() {
        let mut tracker = Tracker::default();
        let id = Id::new();
        frame(
            &mut tracker,
            &[
                solid(id, rect(0, 0, 10, 10), 1.0),
                solid(id, rect(50, 50, 10, 10), 1.0),
            ],
        );
        assert_eq!(
            frame(
                &mut tracker,
                &[
                    solid(id, rect(0, 0, 10, 10), 1.0),
                    solid(id, rect(60, 50, 10, 10), 1.0)
                ]
            )
            .len(),
            2,
            "only the second instance moved"
        );
    }

    #[test]
    fn a_clipped_element_shows_damages_and_hides_only_within_its_clip() {
        let mut tracker = Tracker::default();
        let (top, under) = (Id::new(), Id::new());
        let clipped =
            |color| opaque(solid(top, rect(10, 10, 40, 40), color)).clipped(rect(30, 30, 50, 50));
        let below = solid(under, rect(0, 0, 100, 100), 0.5);
        frame(&mut tracker, &[clipped(1.0), below.clone()]);
        assert_eq!(
            frame(&mut tracker, &[clipped(0.2), below.clone()]),
            vec![rect(30, 30, 20, 20)]
        );
        let drawn = tracker.frame(vec![clipped(0.2), below], Size::from(SIZE), 0, CLEAR);
        let (_, over) = &drawn.draws[1];
        assert_eq!(over, &vec![rect(30, 30, 20, 20)]);
        let (_, under_drawn) = &drawn.draws[0];
        assert!(
            under_drawn
                .iter()
                .all(|rect| rect.intersection(rect_hidden()).is_none())
        );
        let shown: i32 = under_drawn
            .iter()
            .map(|rect| rect.size.w * rect.size.h)
            .sum();
        assert_eq!(shown, 100 * 100 - 20 * 20);
    }

    fn rect_hidden() -> Rect {
        rect(30, 30, 20, 20)
    }

    #[test]
    fn too_many_rectangles_become_the_one_around_them() {
        let rects: Vec<Rect> = (0..40).map(|x| rect(x * 2, 0, 1, 1)).collect();
        assert_eq!(shaped(rects, rect(0, 0, 100, 100)), vec![rect(0, 0, 79, 1)]);
        let nested = vec![rect(0, 0, 10, 10), rect(2, 2, 3, 3)];
        assert_eq!(
            shaped(nested, rect(0, 0, 100, 100)),
            vec![rect(0, 0, 10, 10)]
        );
    }

    #[test]
    fn any_number_of_rectangles_become_the_one_around_them_at_once() {
        let rects: Vec<Rect> = (0..100_000)
            .map(|at| rect(at % 1000 * 2, at / 1000 * 2, 1, 1))
            .collect();
        let started = std::time::Instant::now();
        let shaped = shaped(rects, rect(0, 0, 4000, 4000));
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(shaped, vec![rect(0, 0, 1999, 199)]);
    }

    #[test]
    fn thousands_of_small_opaque_elements_are_compared_at_once() {
        let mut tracker = Tracker::default();
        let elements: Vec<Element<Picture>> = (0..5000)
            .map(|at| opaque(solid(Id::new(), rect(at % 50 * 2, at / 50, 1, 1), 1.0)))
            .collect();
        let started = std::time::Instant::now();
        assert_eq!(frame(&mut tracker, &elements), whole());
        assert_eq!(frame(&mut tracker, &elements), Vec::new());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn damage_that_overlaps_is_drawn_over_once() {
        let mut tracker = Tracker::default();
        let moving = Id::new();
        frame(&mut tracker, &[solid(moving, rect(10, 10, 30, 30), 1.0)]);
        let damage = frame(&mut tracker, &[solid(moving, rect(20, 20, 30, 30), 1.0)]);
        for (index, a) in damage.iter().enumerate() {
            for b in &damage[index + 1..] {
                assert!(!a.overlaps(*b), "{a:?} and {b:?} overlap");
            }
        }
        let area: i32 = damage.iter().map(|rect| rect.size.w * rect.size.h).sum();
        assert_eq!(
            area,
            30 * 30 * 2 - 20 * 20,
            "the old and the new place, once"
        );
    }

    #[test]
    fn idle_third_slot_replays_only_accumulated_damage_past_kept_frames() {
        let mut tracker = Tracker::default();
        let bg = Id::new();
        let caret = Id::new();
        let size = Size::from(SIZE);
        // Prime all three swapchain slots once.
        for slot in 0..3 {
            let drawn = tracker.slot_frame(
                vec![
                    solid(caret, rect(10, 10, 4, 16), 1.0),
                    opaque(solid(bg, rect(0, 0, 100, 100), 0.5)),
                ],
                size,
                slot,
                true,
                CLEAR,
            );
            assert_eq!(drawn.damage, whole());
        }
        // Ping-pong slots 0 and 1 for 12 frames (well past KEPT_FRAMES=4)
        // toggling only the small caret rect.
        for step in 0..12 {
            let slot = step % 2;
            let color = if step % 2 == 0 { 0.2 } else { 0.8 };
            let drawn = tracker.changed_slot_frame(
                vec![
                    solid(caret, rect(10, 10, 4, 16), color),
                    opaque(solid(bg, rect(0, 0, 100, 100), 0.5)),
                ],
                size,
                slot,
                false,
                CLEAR,
            );
            assert_eq!(drawn.damage, vec![rect(10, 10, 4, 16)]);
        }
        // Acquiring the long-idle third slot (slot 2) redraws only the caret rect.
        let drawn = tracker.changed_slot_frame(
            vec![
                solid(caret, rect(10, 10, 4, 16), 0.9),
                opaque(solid(bg, rect(0, 0, 100, 100), 0.5)),
            ],
            size,
            2,
            false,
            CLEAR,
        );
        assert_eq!(drawn.damage, vec![rect(10, 10, 4, 16)]);
    }

    fn crowd(count: usize) -> Vec<Element<Picture>> {
        (0..count)
            .map(|at| {
                let at = i32::try_from(at).unwrap();
                solid(Id::new(), rect(at % 90, at / 90 % 90, 10, 10), 1.0)
            })
            .collect()
    }

    #[test]
    fn thousands_of_elements_restacked_are_compared_at_once() {
        let mut tracker = Tracker::default();
        let mut elements = crowd(20_000);
        frame(&mut tracker, &elements);
        elements.reverse();
        let started = std::time::Instant::now();
        let damage = frame(&mut tracker, &elements);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "compared in {:?}",
            started.elapsed()
        );
        assert_eq!(damage, [rect(0, 0, 99, 99)]);
    }

    #[test]
    fn many_elements_restacked_damage_every_overlap_of_those_swapped() {
        let elements = crowd(400);
        let shown: Vec<Shown> = (0..elements.len())
            .map(|at| Shown {
                at,
                key: (elements[at].id, 0),
                count: None,
                visible: 0..0,
            })
            .collect();
        // The hundred at the bottom came to the top, every seventh shown
        // for the first time.
        let was: Vec<Option<usize>> = (0..elements.len())
            .map(|at| (at % 7 != 3).then_some((at + 300) % 400))
            .collect();
        let damage = reordered(&was, &elements, &shown);
        for (above, top) in elements.iter().enumerate() {
            for (below, under) in elements.iter().enumerate().skip(above + 1) {
                let (Some(top_was), Some(under_was)) = (was[above], was[below]) else {
                    continue;
                };
                if under_was > top_was {
                    continue;
                }
                let Some(overlap) = top.geometry.intersection(under.geometry) else {
                    continue;
                };
                assert!(
                    damage
                        .iter()
                        .any(|rect| rect.intersection(overlap) == Some(overlap)),
                    "{overlap:?} of {above} over {below} not in {damage:?}"
                );
            }
        }
    }

    #[test]
    fn changing_an_elements_hole_or_reach_emits_damage() {
        let mut tracker = Tracker::default();
        let id = Id::new();
        let mut elem = solid(id, rect(0, 0, 40, 40), 1.0);
        elem.hole = Some(rect(10, 10, 20, 20));
        frame(&mut tracker, std::slice::from_ref(&elem));

        let mut resized_hole = elem.clone();
        resized_hole.hole = Some(rect(12, 12, 16, 16));
        assert!(!resized_hole.same_as(&elem));
        assert_eq!(
            frame(&mut tracker, std::slice::from_ref(&resized_hole)),
            vec![rect(0, 0, 40, 40)]
        );

        let mut no_hole = resized_hole.clone();
        no_hole.hole = None;
        assert_eq!(
            frame(&mut tracker, std::slice::from_ref(&no_hole)),
            vec![rect(0, 0, 40, 40)]
        );
        assert!(frame(&mut tracker, std::slice::from_ref(&no_hole)).is_empty());

        let mut with_reach = no_hole.clone();
        with_reach.reach = 8;
        assert!(!with_reach.same_as(&no_hole));
        assert_eq!(
            frame(&mut tracker, std::slice::from_ref(&with_reach)),
            vec![rect(0, 0, 40, 40)]
        );
    }

    #[test]
    fn tracker_reuses_visible_pool_across_culling_holes_reordering_and_removal() {
        let mut tracker = Tracker::default();
        let size = Size::from(SIZE);
        let top_id = Id::new();
        let mid_id = Id::new();
        let bg_id = Id::new();

        let mut rim = solid(top_id, rect(10, 10, 40, 40), 1.0);
        rim.hole = Some(rect(20, 20, 20, 20));
        let mid = opaque(solid(mid_id, rect(15, 15, 30, 30), 0.7));
        let bg = opaque(solid(bg_id, rect(0, 0, 100, 100), 0.2));

        let first = tracker.frame(vec![rim.clone(), mid.clone(), bg.clone()], size, 0, CLEAR);
        assert_eq!(first.damage, whole());
        assert_eq!(first.draws.len(), 3);
        assert!(first.clear.is_empty());
        let bg_area: i32 = first.draws[0].1.iter().map(|r| r.size.w * r.size.h).sum();
        assert_eq!(bg_area, 100 * 100 - 30 * 30);
        let rim_area: i32 = first.draws[2].1.iter().map(|r| r.size.w * r.size.h).sum();
        assert_eq!(rim_area, 40 * 40 - 20 * 20);
        let pool_len = tracker.visible_pool.len();
        let pool_cap = tracker.visible_pool.capacity();
        assert!(pool_len > 0);

        for _ in 0..5 {
            let idle =
                tracker.changed_frame(vec![rim.clone(), mid.clone(), bg.clone()], size, 1, CLEAR);
            assert!(idle.is_empty());
            assert_eq!(tracker.visible_pool.len(), pool_len);
            assert_eq!(tracker.visible_pool.capacity(), pool_cap);
        }

        let swapped = tracker.frame(vec![mid.clone(), rim.clone(), bg.clone()], size, 1, CLEAR);
        assert!(!swapped.damage.is_empty());
        assert!(
            swapped
                .damage
                .iter()
                .all(|r| r.overlaps(rect(15, 15, 30, 30)))
        );

        let removed = tracker.frame(vec![bg], size, 1, CLEAR);
        assert!(!removed.damage.is_empty());
        assert_eq!(removed.draws.len(), 1);
        assert_eq!(tracker.visible_pool.len(), 1);
        assert_eq!(tracker.visible_pool.capacity(), pool_cap);
    }
}
