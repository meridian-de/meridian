//! Layout algorithms for container views: flex boxes, flow/grid wrapping,
//! multi-column masonry, and 2D grids.

use meridian_text::Typesetter;

use super::index;
use crate::{
    tree::{Node, Place},
    view::{Axis, Cell},
};

pub(super) fn wrap_places<M>(
    children: &mut [Node<M>],
    width: f32,
    spacing: [f32; 2],
    item_width: Option<(f32, f32)>,
    typesetter: &mut Typesetter,
) -> (Vec<Place>, f32) {
    if children.is_empty() {
        return (Vec::new(), 0.0);
    }
    if let Some((min_w, max_w)) = item_width {
        return wrap_uniform_columns(children, width, spacing, (min_w, max_w), typesetter);
    }
    wrap_flow_lines(children, width, spacing, typesetter)
}

fn wrap_uniform_columns<M>(
    children: &mut [Node<M>],
    width: f32,
    [gap_x, gap_y]: [f32; 2],
    (min_w, max_w): (f32, f32),
    typesetter: &mut Typesetter,
) -> (Vec<Place>, f32) {
    let min_w = min_w.max(1.0);
    let max_w = max_w.max(min_w);
    let fit = if width.is_finite() {
        ((width + gap_x) / (min_w + gap_x)).floor().max(1.0) as usize
    } else {
        children.len()
    };
    let cols = fit.min(children.len()).max(1);
    let col_w = if width.is_finite() {
        ((width - gap_x * (cols - 1) as f32) / cols as f32).clamp(0.0, max_w)
    } else {
        max_w
    };
    let mut places: Vec<Place> = Vec::with_capacity(children.len());
    let mut y = 0.0_f32;
    for (row_idx, chunk) in children.chunks_mut(cols).enumerate() {
        if row_idx > 0 {
            y += gap_y;
        }
        let row_h = chunk
            .iter_mut()
            .map(|child| child.measure(Axis::Down, Some(col_w), typesetter).1)
            .fold(0.0_f32, f32::max);
        for col_idx in 0..chunk.len() {
            places.push(Place {
                x: col_idx as f32 * (col_w + gap_x),
                y,
                width: col_w,
                height: row_h,
            });
        }
        y += row_h;
    }
    (places, y)
}

fn wrap_flow_lines<M>(
    children: &mut [Node<M>],
    width: f32,
    [gap_x, gap_y]: [f32; 2],
    typesetter: &mut Typesetter,
) -> (Vec<Place>, f32) {
    let mut places: Vec<Place> = Vec::with_capacity(children.len());
    let mut y = 0.0_f32;
    let mut line_x = 0.0_f32;
    let mut line_h = 0.0_f32;
    let mut line_start = 0_usize;
    let mut first_line = true;
    for child in children.iter_mut() {
        let w = child.measure(Axis::Across, None, typesetter).1.min(width);
        let next_x = if places.len() == line_start {
            0.0
        } else {
            line_x + gap_x
        };
        if places.len() > line_start && next_x + w > width + 0.5 {
            if !first_line {
                y += gap_y;
            }
            first_line = false;
            finish_wrap_line(&mut places[line_start..], y, line_h);
            y += line_h;
            line_start = places.len();
            line_x = 0.0;
            line_h = 0.0;
        }
        let x = if places.len() == line_start {
            0.0
        } else {
            line_x + gap_x
        };
        let h = child.measure(Axis::Down, Some(w), typesetter).1;
        places.push(Place {
            x,
            y: 0.0,
            width: w,
            height: h,
        });
        line_x = x + w;
        line_h = line_h.max(h);
    }
    if places.len() > line_start {
        if !first_line {
            y += gap_y;
        }
        finish_wrap_line(&mut places[line_start..], y, line_h);
        y += line_h;
    }
    (places, y)
}

fn finish_wrap_line(line: &mut [Place], y: f32, height: f32) {
    for place in line {
        place.y = y;
        place.height = height;
    }
}

impl<M> Node<M> {
    pub(super) fn allocate_columns(
        &mut self,
        width: f32,
        count: usize,
        spacing: [f32; 2],
        typesetter: &mut Typesetter,
    ) {
        let width = column_width(width, count, spacing[0]);
        let (placed, _) = in_columns(
            &mut self.children,
            count,
            Some(width),
            spacing[1],
            typesetter,
        );
        for (child, (column, y, height)) in self.children.iter_mut().zip(placed) {
            let place = Place {
                x: column as f32 * (width + spacing[0]),
                y,
                width,
                height,
            };
            child.allocate(place, typesetter);
        }
    }

    pub(super) fn allocate_wrap(
        &mut self,
        width: f32,
        spacing: [f32; 2],
        item_width: Option<(f32, f32)>,
        typesetter: &mut Typesetter,
    ) {
        let (places, _) = wrap_places(&mut self.children, width, spacing, item_width, typesetter);
        for (child, place) in self.children.iter_mut().zip(places) {
            child.allocate(place, typesetter);
        }
    }

    pub(super) fn allocate_grid(
        &mut self,
        spacing: [f32; 2],
        homogeneous: [bool; 2],
        whole: Place,
        typesetter: &mut Typesetter,
    ) {
        let [across, down] = spacing;
        let columns = self.lines(Axis::Across, &[], spacing, homogeneous, typesetter);
        let columns = edges(&columns.share(whole.width, across, homogeneous[0]), across);
        let widths: Vec<Option<f32>> = self
            .children
            .iter()
            .map(|child| Some(spanned(&columns, child.layout.cell, Axis::Across)))
            .collect();
        let rows = self.lines(Axis::Down, &widths, spacing, homogeneous, typesetter);
        let rows = edges(&rows.share(whole.height, down, homogeneous[1]), down);
        for child in &mut self.children {
            let at = child.layout.cell.at;
            let place = Place {
                x: columns[at[0]].0,
                y: rows[at[1]].0,
                width: spanned(&columns, child.layout.cell, Axis::Across),
                height: spanned(&rows, child.layout.cell, Axis::Down),
            };
            child.allocate(place, typesetter);
        }
    }

    pub(super) fn allocate_boxed(
        &mut self,
        (along, spacing, homogeneous): (Axis, f32, bool),
        whole: Place,
        typesetter: &mut Typesetter,
    ) {
        let Place { width, height, .. } = whole;
        let (room, across) = match along {
            Axis::Across => (width, height),
            Axis::Down => (height, width),
        };
        if self.layout.leaves_out {
            self.leave_out_overflow(along, room, spacing, typesetter);
        }
        let sizes = self.distribute(
            along,
            room,
            Some(across),
            (spacing, homogeneous),
            |child| !child.left_out,
            typesetter,
        );
        for (child, (start, end)) in self
            .children
            .iter_mut()
            .filter(|child| !child.left_out)
            .zip(edges(&sizes, spacing))
        {
            let place = match along {
                Axis::Across => Place {
                    x: start,
                    width: end - start,
                    ..whole
                },
                Axis::Down => Place {
                    y: start,
                    height: end - start,
                    ..whole
                },
            };
            child.allocate(place, typesetter);
        }
    }

    fn leave_out_overflow(
        &mut self,
        along: Axis,
        room: f32,
        spacing: f32,
        typesetter: &mut Typesetter,
    ) {
        let mut giving: Vec<(u32, usize)> = self
            .children
            .iter()
            .enumerate()
            .filter_map(|(at, child)| child.layout.gives_way.map(|rank| (rank, at)))
            .collect();
        giving.sort_by_key(|&(rank, at)| (rank, std::cmp::Reverse(at)));
        let leasts: Vec<f32> = self
            .children
            .iter_mut()
            .map(|child| child.measure(along, None, typesetter).0)
            .collect();
        let gaps = spacing * self.children.len().saturating_sub(1) as f32;
        let mut taken = leasts.iter().sum::<f32>() + gaps;
        let mut left = Vec::new();
        for (_, at) in giving {
            if taken <= room {
                break;
            }
            taken -= leasts[at] + spacing;
            left.push(at);
        }
        let mut changed = false;
        for (at, child) in self.children.iter_mut().enumerate() {
            let left_out = left.contains(&at);
            changed |= child.left_out != left_out;
            child.left_out = left_out;
        }
        if changed {
            self.measured.clear();
        }
    }
}

pub(super) fn column_width(width: f32, count: usize, spacing: f32) -> f32 {
    ((width - spacing * (count - 1) as f32) / count as f32).max(0.0)
}

pub(super) fn in_columns<M>(
    children: &mut [Node<M>],
    count: usize,
    width: Option<f32>,
    spacing: f32,
    typesetter: &mut Typesetter,
) -> (Vec<(usize, f32, f32)>, f32) {
    // Where each column ends, none while it is empty.
    let mut ends: Vec<Option<f32>> = vec![None; count];
    let placed = children
        .iter_mut()
        .map(|child| {
            let height = child.measure(Axis::Down, width, typesetter).1;
            let (column, end) = ends
                .iter()
                .copied()
                .enumerate()
                .min_by(|(_, one), (_, other)| one.unwrap_or(0.0).total_cmp(&other.unwrap_or(0.0)))
                .unwrap_or((0, None));
            let y = end.map_or(0.0, |end| end + spacing);
            ends[column] = Some(y + height);
            (column, y, height)
        })
        .collect();
    (placed, ends.into_iter().flatten().fold(0.0, f32::max))
}

pub(super) struct Lines {
    pub(super) least: Vec<f32>,
    pub(super) natural: Vec<f32>,
    pub(super) expand: Vec<bool>,
}

impl Lines {
    pub(super) fn share(&self, room: f32, spacing: f32, homogeneous: bool) -> Vec<f32> {
        let count = self.least.len();
        let free = (room - spacing * count.saturating_sub(1) as f32).max(0.0);
        if homogeneous {
            return vec![free / count as f32; count];
        }
        let measures: Vec<(f32, f32)> = self
            .least
            .iter()
            .copied()
            .zip(self.natural.iter().copied())
            .collect();
        let expand: Vec<Grows> = self
            .expand
            .iter()
            .map(|&expand| if expand { Grows::Freely } else { Grows::Not })
            .collect();
        share(free, &measures, &expand)
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Grows {
    Not,
    UpTo(f32),
    Freely,
}

/// Room `free` shared among things measured as `measures`: each its least,
/// then what is left shared toward each natural size, none given more
/// than it lacks, then the rest shared by those that `expand`, each as
/// far as it grows.
pub(super) fn share(free: f32, measures: &[(f32, f32)], expand: &[Grows]) -> Vec<f32> {
    let count = measures.len();
    let mut sizes: Vec<f32> = measures.iter().map(|&(least, _)| least).collect();
    let mut extra = (free - sizes.iter().sum::<f32>()).max(0.0);
    let gap = |at: usize| measures[at].1 - measures[at].0;
    let mut nearest: Vec<usize> = (0..count).collect();
    nearest.sort_by(|&a, &b| gap(a).total_cmp(&gap(b)).then(a.cmp(&b)));
    for (given, &at) in nearest.iter().enumerate() {
        let share = (extra / (count - given) as f32).min(gap(at));
        sizes[at] += share;
        extra -= share;
    }
    // Those that reach the most they take leave the rest to the others.
    let mut growing: Vec<usize> = (0..count)
        .filter(|&at| !matches!(expand[at], Grows::Not))
        .collect();
    while !growing.is_empty() && extra > 0.0 {
        let share = extra / growing.len() as f32;
        let before = growing.len();
        growing.retain(|&at| {
            let Grows::UpTo(most) = expand[at] else {
                return true;
            };
            if sizes[at] + share < most {
                return true;
            }
            extra -= (most - sizes[at]).max(0.0);
            sizes[at] = sizes[at].max(most);
            false
        });
        if growing.len() == before {
            for &at in &growing {
                sizes[at] += share;
            }
            break;
        }
    }
    sizes
}

/// Where each of `sizes` starts and ends, `spacing` between them, rounded
/// as they add up so that they meet on whole pixels with nothing lost
/// between them.
pub(super) fn edges(sizes: &[f32], spacing: f32) -> Vec<(f32, f32)> {
    let mut at = 0.0;
    sizes
        .iter()
        .map(|size| {
            let edge = (f32::round(at), f32::round(at + size));
            at += size + spacing;
            edge
        })
        .collect()
}

pub(super) fn spanned(edges: &[(f32, f32)], cell: Cell, axis: Axis) -> f32 {
    let (first, span) = (cell.at[index(axis)], cell.span[index(axis)]);
    edges[first + span - 1].1 - edges[first].0
}
