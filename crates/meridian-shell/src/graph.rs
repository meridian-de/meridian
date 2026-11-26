//! Readings over time as a line, filled under it, drawn by the GPU: the
//! newest on the right, the oldest leaving on the left.

use meridian_toolkit::{Paint, Segment, Trace, View, WidgetLayout, WidgetLook, overlay, path};

const LINE_WIDTH: f32 = 1.5;
const FILL_ALPHA: f32 = 0.25;
const TRACK_ALPHA: f32 = 0.08;
const TRACK_RADIUS: f32 = 4.0;

/// A graph of `values`, the oldest first, with `ceiling` at the top and
/// room for `slots` of them across, `height` high, in `color` over a faint
/// track of it.
pub fn view<M: 'static>(
    values: &[f64],
    ceiling: f64,
    slots: usize,
    height: f32,
    color: impl Into<Paint>,
) -> View<M> {
    let color = color.into();
    let traced = traced(values, ceiling, slots, height).map(|(line, fill)| {
        [
            path(fill, Trace::Fill(color.opacity(FILL_ALPHA))),
            path(line, Trace::Line(LINE_WIDTH, color)),
        ]
    });
    overlay(traced.into_iter().flatten())
        .min_size(0.0, height)
        .background(color.opacity(TRACK_ALPHA))
        .radius(TRACK_RADIUS)
        .clip()
        .into()
}

fn traced(
    values: &[f64],
    ceiling: f64,
    slots: usize,
    height: f32,
) -> Option<(Vec<Segment>, Vec<Segment>)> {
    let count = values.len();
    if count == 0 || ceiling <= 0.0 || height <= 0.0 {
        return None;
    }
    let step = 1.0 / slots.saturating_sub(1).max(1) as f32;
    let room = (height - LINE_WIDTH).max(0.0);
    let at = |index: usize, value: f64| {
        let share = (value / ceiling).clamp(0.0, 1.0) as f32;
        (
            1.0 - (count - 1 - index) as f32 * step,
            (LINE_WIDTH / 2.0 + room * (1.0 - share)) / height,
        )
    };
    let mut line = Vec::with_capacity(count + 1);
    let mut fill = Vec::with_capacity(count + 3);
    for (index, value) in values.iter().enumerate() {
        let (x, y) = at(index, *value);
        if index == 0 {
            line.push(Segment::Move(x, y));
            fill.push(Segment::Move(x, 1.0));
        }
        line.push(Segment::Line(x, y));
        fill.push(Segment::Line(x, y));
    }
    fill.extend([Segment::Line(1.0, 1.0), Segment::Close]);
    Some((line, fill))
}
