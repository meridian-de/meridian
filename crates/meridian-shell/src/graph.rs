//! Readings over time as a line, filled under it, drawn by the GPU in the
//! color the widget's style gives it: the newest on the right, the oldest
//! leaving on the left.

use std::{cell::RefCell, rc::Rc};

use gtk::{gsk, prelude::*};
use meridian_toolkit::{
    Paint, Segment, Trace, View, overlay, path,
    style::{Color, alpha},
};

use crate::painted::Painted;

const LINE_WIDTH: f32 = 1.5;
const FILL_ALPHA: f32 = 0.25;
const TRACK_ALPHA: f32 = 0.08;
const TRACK_RADIUS: f32 = 4.0;

#[derive(Default)]
struct Points {
    values: Vec<f64>,
    ceiling: f64,
    slots: usize,
}

pub struct Graph {
    pub widget: Painted,
    points: Rc<RefCell<Points>>,
}

impl Graph {
    /// A graph with the style classes `classes`, the color among them.
    pub fn new(classes: &[&str]) -> Self {
        let points: Rc<RefCell<Points>> = Rc::default();
        let drawn = Rc::clone(&points);
        let widget = Painted::new(move |widget, snapshot, width, height| {
            draw(&drawn.borrow(), &widget.color(), snapshot, width, height);
        });
        widget.add_css_class("graph");
        for class in classes {
            widget.add_css_class(class);
        }
        Self { widget, points }
    }

    /// Shows `values`, the oldest first, with `ceiling` at the top and room
    /// for `slots` of them across.
    pub fn show(&self, values: Vec<f64>, ceiling: f64, slots: usize) {
        self.points.replace(Points {
            values,
            ceiling,
            slots,
        });
        self.widget.queue_draw();
    }
}

fn draw(
    points: &Points,
    color: &gtk::gdk::RGBA,
    snapshot: &gtk::Snapshot,
    width: f32,
    height: f32,
) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let whole = gtk::graphene::Rect::new(0.0, 0.0, width, height);
    let corner = gtk::graphene::Size::new(TRACK_RADIUS, TRACK_RADIUS);
    snapshot.push_rounded_clip(&gsk::RoundedRect::new(
        whole, corner, corner, corner, corner,
    ));
    snapshot.append_color(&tinted(color, TRACK_ALPHA), &whole);
    draw_line(points, color, snapshot, width, height);
    snapshot.pop();
}

/// `color`, `alpha` times as opaque.
pub fn tinted(color: &gtk::gdk::RGBA, alpha: f32) -> gtk::gdk::RGBA {
    gtk::gdk::RGBA::new(
        color.red(),
        color.green(),
        color.blue(),
        color.alpha() * alpha,
    )
}

fn draw_line(
    points: &Points,
    color: &gtk::gdk::RGBA,
    snapshot: &gtk::Snapshot,
    width: f32,
    height: f32,
) {
    let count = points.values.len();
    if count == 0 || points.ceiling <= 0.0 {
        return;
    }
    let step = width / points.slots.saturating_sub(1).max(1) as f32;
    let room = height - LINE_WIDTH;
    let at = |index: usize, value: f64| {
        let x = width - (count - 1 - index) as f32 * step;
        let share = (value / points.ceiling).clamp(0.0, 1.0) as f32;
        (x, LINE_WIDTH / 2.0 + room * (1.0 - share))
    };
    let line = gsk::PathBuilder::new();
    let fill = gsk::PathBuilder::new();
    for (index, value) in points.values.iter().enumerate() {
        let (x, y) = at(index, *value);
        if index == 0 {
            line.move_to(x, y);
            fill.move_to(x, height);
        }
        line.line_to(x, y);
        fill.line_to(x, y);
    }
    fill.line_to(width, height);
    fill.close();
    snapshot.append_fill(
        &fill.to_path(),
        gsk::FillRule::Winding,
        &tinted(color, FILL_ALPHA),
    );
    let stroke = gsk::Stroke::new(LINE_WIDTH);
    stroke.set_line_join(gsk::LineJoin::Round);
    snapshot.append_stroke(&line.to_path(), &stroke, color);
}

/// A graph of `values`, the oldest first, with `ceiling` at the top and
/// room for `slots` of them across, `height` high, in `color` over a faint
/// track of it.
pub fn view<M: 'static>(
    values: &[f64],
    ceiling: f64,
    slots: usize,
    height: f32,
    color: Color,
) -> View<M> {
    let traced = traced(values, ceiling, slots, height).map(|(line, fill)| {
        [
            path(fill, Trace::Fill(Paint::Color(alpha(color, FILL_ALPHA)))),
            path(line, Trace::Line(LINE_WIDTH, Paint::Color(color))),
        ]
    });
    overlay(traced.into_iter().flatten())
        .least(0.0, height)
        .fill(alpha(color, TRACK_ALPHA))
        .radius(TRACK_RADIUS)
        .clip()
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
