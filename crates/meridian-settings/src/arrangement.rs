//! The displays that are on, drawn where they stand to each other, to be
//! dragged into place. A display let go of moves next to the nearest one.

use meridian_displays::arrangement::Setup;
use meridian_toolkit::{
    Align, Drag, DragPhase, Placed, Sides, View, boxed_list, empty, label, overlay, style::Style,
};

use crate::window::Message as Shown;

const PADDING: f32 = 16.0;
const HEIGHT: f32 = 200.0;
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Area {
    fn of(setup: &Setup) -> Self {
        Self {
            x: setup.x,
            y: setup.y,
            width: setup.logical_width(),
            height: setup.logical_height(),
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

#[derive(Clone, Copy, Debug)]
struct Fit {
    scale: f32,
    x: f32,
    y: f32,
}

#[derive(Clone, Copy)]
struct Dragging {
    index: usize,
    x: i32,
    y: i32,
    /// Held while dragging, so the view does not rescale under the pointer.
    fit: Fit,
}

#[derive(Clone)]
pub enum Message {
    Placed(Placed),
    /// The display at an index dragged.
    Dragged(usize, Drag),
}

#[derive(Default)]
pub struct Arrangement {
    setups: Vec<Setup>,
    primary: Option<String>,
    size: Option<(f32, f32)>,
    dragging: Option<Dragging>,
}

impl Arrangement {
    /// The primary display, if any, is marked as it is in panels.
    pub fn show(&mut self, setups: Vec<Setup>, primary: Option<String>) {
        self.primary = primary;
        if self.dragging.is_none() {
            self.setups = setups;
        }
    }

    /// Takes what it is told; the layout as a display was dragged to,
    /// starting at 0,0, once one is let go of somewhere else.
    pub fn update(&mut self, message: &Message) -> Option<Vec<Setup>> {
        match *message {
            Message::Placed(placed) => {
                self.size = Some((placed.width, placed.height));
                None
            }
            Message::Dragged(index, drag) => self.drag(index, drag),
        }
    }

    fn drag(&mut self, index: usize, drag: Drag) -> Option<Vec<Setup>> {
        match drag.phase {
            DragPhase::Began => {
                let setup = self.setups.get(index)?;
                self.dragging = Some(Dragging {
                    index,
                    x: setup.x,
                    y: setup.y,
                    fit: self.fit()?,
                });
                self.moved(drag);
                None
            }
            DragPhase::Moved => {
                self.moved(drag);
                None
            }
            DragPhase::Ended | DragPhase::Refused => {
                self.moved(drag);
                let dragging = self.dragging.take()?;
                let setups = &mut self.setups;
                let (x, y) = (setups[dragging.index].x, setups[dragging.index].y);
                let (x, y) =
                    place_near(setups, dragging.index, x, y).unwrap_or((dragging.x, dragging.y));
                setups[dragging.index].x = x;
                setups[dragging.index].y = y;
                ((x, y) != (dragging.x, dragging.y)).then(|| normalized(setups))
            }
        }
    }

    fn moved(&mut self, drag: Drag) {
        let Some(dragging) = self.dragging else {
            return;
        };
        if let Some(setup) = self.setups.get_mut(dragging.index) {
            setup.x = dragging.x + (drag.dx / dragging.fit.scale).round() as i32;
            setup.y = dragging.y + (drag.dy / dragging.fit.scale).round() as i32;
        }
    }

    fn fit(&self) -> Option<Fit> {
        let (width, height) = self.size?;
        let areas = self
            .setups
            .iter()
            .filter(|setup| setup.enabled)
            .map(Area::of);
        let (left, top, right, bottom) =
            areas.fold(None, |bounds: Option<(i32, i32, i32, i32)>, area| {
                let (left, top, right, bottom) =
                    bounds.unwrap_or((area.x, area.y, area.x + area.width, area.y + area.height));
                Some((
                    left.min(area.x),
                    top.min(area.y),
                    right.max(area.x + area.width),
                    bottom.max(area.y + area.height),
                ))
            })?;
        let width = width - 2.0 * PADDING;
        let height = height - 2.0 * PADDING;
        let (span_x, span_y) = ((right - left).max(1) as f32, (bottom - top).max(1) as f32);
        let scale = (width / span_x).min(height / span_y);
        Some(Fit {
            scale,
            x: PADDING + (width - span_x * scale) / 2.0 - left as f32 * scale,
            y: PADDING + (height - span_y * scale) / 2.0 - top as f32 * scale,
        })
    }

    pub fn view(&self, style: &Style, told: fn(Message) -> Shown) -> View<Shown> {
        let fit = self
            .dragging
            .map(|dragging| dragging.fit)
            .or_else(|| self.fit());
        let dragged = self.dragging.map(|dragging| dragging.index);
        let mut displays = Vec::new();
        // The dragged display goes over the others.
        let order = (0..self.setups.len())
            .filter(|index| Some(*index) != dragged)
            .chain(dragged);
        for index in order.filter(|_| fit.is_some()) {
            let (setup, fit) = (&self.setups[index], fit.expect("a fit"));
            if !setup.enabled {
                continue;
            }
            let area = Area::of(setup);
            let (x, y) = (
                fit.x + area.x as f32 * fit.scale,
                fit.y + area.y as f32 * fit.scale,
            );
            let (width, height) = (
                (area.width as f32 * fit.scale - 2.0).max(0.0),
                (area.height as f32 * fit.scale - 2.0).max(0.0),
            );
            let mut parts = Vec::new();
            if self.primary.as_deref() == Some(setup.head.name.as_str()) {
                parts.push(
                    empty()
                        .least(0.0, (height / 4.0).min(6.0))
                        .fill([1.0, 1.0, 1.0, 0.8])
                        .align(Align::Fill, Align::Start)
                        .key("primary"),
                );
            }
            parts.push(
                label(setup.head.name.clone())
                    .ellipsize()
                    .foreground(WHITE)
                    .align(Align::Center, Align::Center)
                    .key("name"),
            );
            let opacity = if Some(index) == dragged { 0.6 } else { 0.9 };
            let mut color = style.accent.background;
            color[3] *= opacity;
            displays.push(
                overlay(parts)
                    .least(width, height)
                    .most_across(width)
                    .clip()
                    .fill(color)
                    .on_drag(move |drag| told(Message::Dragged(index, drag)))
                    .align(Align::Start, Align::Start)
                    .margin(Sides {
                        left: x + 1.0,
                        top: y + 1.0,
                        ..Sides::default()
                    })
                    .key(("display", setup.head.name.clone())),
            );
        }
        boxed_list(
            style,
            false,
            None,
            [overlay(displays)
                .least(0.0, HEIGHT)
                .on_placed(move |placed| told(Message::Placed(placed)))],
        )
    }
}

fn normalized(setups: &[Setup]) -> Vec<Setup> {
    let enabled = setups.iter().filter(|setup| setup.enabled);
    let left = enabled.clone().map(|setup| setup.x).min().unwrap_or(0);
    let top = enabled.map(|setup| setup.y).min().unwrap_or(0);
    setups
        .iter()
        .cloned()
        .map(|mut setup| {
            if setup.enabled {
                setup.x -= left;
                setup.y -= top;
            }
            setup
        })
        .collect()
}

/// Where a display dropped at `x`, `y` goes: against a side of another
/// display with at least some of its edge shared, so the pointer can cross,
/// over none of them, as close as can be to where it was let go. Edges
/// within reach of lining up with the other display's line up.
fn place_near(setups: &[Setup], moved: usize, x: i32, y: i32) -> Option<(i32, i32)> {
    let this = Area::of(&setups[moved]);
    let reach = this.width.max(this.height) / 10;
    let align = |position: i32, size: i32, start: i32, length: i32| {
        let position = position.clamp(start - size + 1, start + length - 1);
        if (position - start).abs() <= reach {
            start
        } else if (position + size - (start + length)).abs() <= reach {
            start + length - size
        } else {
            position
        }
    };
    let others: Vec<Area> = setups
        .iter()
        .enumerate()
        .filter(|&(index, setup)| index != moved && setup.enabled)
        .map(|(_, setup)| Area::of(setup))
        .collect();
    let free = |(candidate_x, candidate_y): &(i32, i32)| {
        let placed = Area {
            x: *candidate_x,
            y: *candidate_y,
            ..this
        };
        others.iter().all(|other| !placed.overlaps(other))
    };
    let distance = |(candidate_x, candidate_y): &(i32, i32)| {
        f64::from(candidate_x - x).hypot(f64::from(candidate_y - y))
    };
    others
        .iter()
        .flat_map(|other| {
            let along_y = align(y, this.height, other.y, other.height);
            let along_x = align(x, this.width, other.x, other.width);
            [
                (other.x + other.width, along_y),
                (other.x - this.width, along_y),
                (along_x, other.y + other.height),
                (along_x, other.y - this.height),
            ]
        })
        .filter(free)
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
}

#[cfg(test)]
mod tests {
    use meridian_displays::arrangement::{Head, Mode};

    use super::*;

    fn setup(name: &str, width: i32, height: i32, x: i32) -> Setup {
        let mode = Mode {
            width,
            height,
            refresh: 60000,
            preferred: true,
        };
        Setup::of(&Head {
            name: name.to_owned(),
            modes: vec![mode],
            current: Some(mode),
            enabled: true,
            x,
            scale: 1.0,
            ..Head::default()
        })
    }

    #[test]
    fn a_display_dropped_below_another_lines_up_with_it() {
        let setups = [
            setup("DP-1", 1920, 1080, 0),
            setup("DP-2", 1920, 1080, 1920),
        ];
        assert_eq!(place_near(&setups, 1, 100, 1200), Some((0, 1080)));
    }

    #[test]
    fn a_display_dropped_over_another_goes_to_its_nearest_side_lined_up() {
        let setups = [setup("DP-1", 1920, 1080, 0), setup("DP-2", 1280, 720, 1920)];
        assert_eq!(place_near(&setups, 1, 1500, 300), Some((1920, 360)));
    }

    #[test]
    fn the_layout_starts_at_the_origin() {
        let mut setups = vec![setup("DP-1", 1920, 1080, 0), setup("DP-2", 1920, 1080, 0)];
        setups[1].x = -1920;
        setups[1].y = -100;
        let normalized = normalized(&setups);
        assert_eq!(
            normalized
                .iter()
                .map(|setup| (setup.x, setup.y))
                .collect::<Vec<_>>(),
            [(1920, 100), (0, 0)]
        );
    }
}
