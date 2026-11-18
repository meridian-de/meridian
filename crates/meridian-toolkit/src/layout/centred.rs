//! Centered rows, and the views in them that give way when room runs short.

use meridian_text::Typesetter;

use super::{Grows, largest, share};
use crate::{
    tree::{Node, Place, Shown},
    view::Axis,
};

impl<M> Node<M> {
    pub(super) fn measure_centred(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        let measures: Vec<(f32, f32)> = self
            .children
            .iter_mut()
            .map(|child| {
                child.measure(
                    axis,
                    (axis == Axis::Across).then_some(for_size).flatten(),
                    typesetter,
                )
            })
            .collect();
        if axis == Axis::Down {
            return measures.into_iter().fold((0.0, 0.0), largest);
        }
        let least = measures.iter().map(|measure| measure.0).sum();
        let [start, middle, end] =
            [0, 1, 2].map(|at| measures.get(at).map_or(0.0, |measure| measure.1));
        (least, 2.0 * start.max(end) + middle)
    }

    pub(super) fn allocate_centred(&mut self, whole: Place, typesetter: &mut Typesetter) {
        for child in &mut self.children {
            // Rows deep in it may leave out other views than they did.
            child.unlay();
            let mut rows = Vec::new();
            child.giving_rows(&mut rows);
            for row in rows {
                row.leave_out(&[], false);
            }
            child.collapse_emptied();
        }
        let mut measures: Vec<(f32, f32)> = self
            .children
            .iter_mut()
            .map(|child| child.measure(Axis::Across, Some(whole.height), typesetter))
            .collect();
        if measures.iter().map(|measure| measure.0).sum::<f32>() > whole.width {
            let mut lanes: Vec<Vec<&mut Self>> = self
                .children
                .iter_mut()
                .map(|child| {
                    let mut rows = Vec::new();
                    child.giving_rows(&mut rows);
                    rows
                })
                .collect();
            let freed = leave_out_to_fit(&mut lanes, &measures, whole.width, typesetter);
            for (measure, freed) in measures.iter_mut().zip(freed) {
                *measure = (measure.0 - freed.0, measure.1 - freed.1);
            }
            for child in &mut self.children {
                child.collapse_emptied();
            }
        }
        for (child, (start, end)) in self
            .children
            .iter_mut()
            .zip(centred(whole.width, &measures))
        {
            let place = Place {
                x: start,
                width: end - start,
                ..whole
            };
            child.allocate(place, typesetter);
        }
    }

    fn holds_giving(&self) -> bool {
        matches!(self.shown, Shown::Boxed { .. })
            && self
                .children
                .iter()
                .any(|child| child.layout.gives_way.is_some() || child.layout.for_left_out)
    }

    fn giving_rows<'a>(&'a mut self, rows: &mut Vec<&'a mut Self>) {
        if self.holds_giving() {
            rows.push(self);
            return;
        }
        for child in &mut self.children {
            child.giving_rows(rows);
        }
    }

    fn leave_out(&mut self, left: &[usize], more: bool) {
        for (at, child) in self.children.iter_mut().enumerate() {
            child.left_out = if child.layout.for_left_out {
                !more
            } else {
                left.contains(&at)
            };
        }
    }

    fn collapse_emptied(&mut self) {
        for child in &mut self.children {
            if child.layout.collapses {
                child.left_out = child.emptied();
            }
            child.collapse_emptied();
        }
    }

    fn emptied(&mut self) -> bool {
        let mut rows = Vec::new();
        self.giving_rows(&mut rows);
        !rows.is_empty()
            && rows
                .iter()
                .all(|row| row.children.iter().all(|child| child.left_out))
    }

    fn freed_by(&mut self, left: &[usize], more: bool, typesetter: &mut Typesetter) -> (f32, f32) {
        let Shown::Boxed { spacing, .. } = self.shown else {
            return (0.0, 0.0);
        };
        if left.is_empty() && !more {
            return (0.0, 0.0);
        }
        let mut freed = (spacing * left.len() as f32, spacing * left.len() as f32);
        for (at, child) in self.children.iter_mut().enumerate() {
            let sign = if child.layout.for_left_out {
                if !more {
                    continue;
                }
                -1.0
            } else if left.contains(&at) {
                1.0
            } else {
                continue;
            };
            let (least, natural) = child.measure(Axis::Across, None, typesetter);
            let spaced = if child.layout.for_left_out {
                spacing
            } else {
                0.0
            };
            freed.0 += sign * (least + spaced);
            freed.1 += sign * (natural + spaced);
        }
        freed
    }
}

/// Leaves out of `lanes`, the rows holding views that give way in each of
/// a centered row's start, middle and end measured as `measures`, those
/// views of the lowest rank first until the three take no more than `room`
/// at least: how much less each then takes, least and natural.
fn leave_out_to_fit<M>(
    lanes: &mut [Vec<&mut Node<M>>],
    measures: &[(f32, f32)],
    room: f32,
    typesetter: &mut Typesetter,
) -> Vec<(f32, f32)> {
    let mut giving: Vec<(u32, usize, usize, usize)> = lanes
        .iter()
        .enumerate()
        .flat_map(|(lane, rows)| {
            rows.iter().enumerate().flat_map(move |(row, node)| {
                node.children
                    .iter()
                    .enumerate()
                    .filter_map(move |(at, child)| Some((child.layout.gives_way?, lane, row, at)))
            })
        })
        .collect();
    giving.sort_unstable();
    let mut left: Vec<Vec<Vec<usize>>> = lanes
        .iter()
        .map(|rows| vec![Vec::new(); rows.len()])
        .collect();
    let mut freed = vec![(0.0, 0.0); lanes.len()];
    let mut least: f32 = measures.iter().map(|measure| measure.0).sum();
    for (_, lane, row, at) in giving {
        if least <= room {
            break;
        }
        left[lane][row].push(at);
        let more = left[lane].iter().any(|left| !left.is_empty());
        let now = lanes[lane]
            .iter_mut()
            .zip(&left[lane])
            .map(|(node, left)| node.freed_by(left, more, typesetter))
            .fold((0.0, 0.0), |sum, freed| (sum.0 + freed.0, sum.1 + freed.1));
        least -= now.0 - freed[lane].0;
        freed[lane] = now;
    }
    for (rows, left) in lanes.iter_mut().zip(&left) {
        let more = left.iter().any(|left| !left.is_empty());
        for (row, left) in rows.iter_mut().zip(left) {
            row.leave_out(left, more);
        }
    }
    freed
}

/// Where a start, a middle and an end measured as `measures` start and
/// end across `room`: the middle in the middle unless that crowds an end,
/// each end given the room up to it.
fn centred(room: f32, measures: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let [start, middle, end] = [0, 1, 2].map(|at| measures.get(at).copied().unwrap_or_default());
    let middle_width = middle.1.min((room - start.0 - end.0).max(middle.0));
    let sides = (room - middle_width).max(0.0);
    let middle_at = if start.1 + end.1 <= sides {
        ((room - middle_width) / 2.0).clamp(start.1, room - end.1 - middle_width)
    } else {
        share(sides, &[start, end], &[Grows::Not, Grows::Not])[0]
    }
    .round();
    let middle_end = (middle_at + middle_width).round();
    vec![
        (0.0, middle_at),
        (middle_at, middle_end),
        (middle_end, room.max(middle_end)),
    ]
    .into_iter()
    .take(measures.len())
    .collect()
}
