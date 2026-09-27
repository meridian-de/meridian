//! The overview: the windows of the workspace shown, spread out side by side
//! over their outputs and scaled down alike, to pick one from. Windows stay
//! where they are for their clients and keep drawing; only where they are
//! drawn changes.

use std::time::Instant;

use smithay::{
    backend::{
        allocator::Fourcc,
        input::InputTime,
        renderer::element::{Id, memory::MemoryRenderBuffer},
    },
    input::keyboard::Keysym,
    utils::{Logical, Point, Rectangle, Size, Transform},
};

use crate::{
    animation::{Kind, Motion, Pose, Ramp},
    layers::usable_area,
    shell::output_area,
    state::State,
    window::{Window, WindowId, center},
};

const MARGIN: i32 = 48;
const GAP: f64 = 32.0;
const ROW_GAP: f64 = 56.0;
const LIFT: f64 = 1.04;
/// How far the highlight reaches out around the selected window.
pub const HIGHLIGHT: f64 = 5.0;
/// Premultiplied: white, faint.
pub const HIGHLIGHT_COLOR: [f32; 4] = [0.3, 0.3, 0.3, 0.3];
/// Premultiplied black over the outputs.
pub const DIM_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 0.4];
/// The title's pill: text inset, how far below the window, how wide at most.
pub const TITLE_PAD_X: f64 = 12.0;
pub const TITLE_PAD_Y: f64 = 6.0;
pub const TITLE_BELOW: f64 = 10.0;
/// Premultiplied.
pub const TITLE_PILL: [f32; 4] = [0.0, 0.0, 0.0, 0.6];
const TITLE_MAX_WIDTH: f64 = 360.0;

#[derive(Debug)]
pub struct Overview {
    /// True while open; false while animating closed as windows return.
    pub active: bool,
    places: Vec<Place>,
    selected: Option<WindowId>,
    pressed: bool,
    /// How far the dim, the highlight and the title are shown.
    pub shown: Ramp,
    pub title: Option<Title>,
    pub dim: Id,
    pub highlight: Id,
}

#[derive(Debug)]
struct Place {
    id: WindowId,
    frame: Rectangle<i32, Logical>,
    output: std::ops::Range<usize>,
    row: usize,
    motion: Motion,
}

/// The selected window's title, drawn in a pill.
#[derive(Debug)]
pub struct Title {
    /// The text alone, white; the GPU paints the pill under it.
    pub text: MemoryRenderBuffer,
    pub size: Size<i32, Logical>,
    pub pill: Id,
}

impl Overview {
    /// Where a window is drawn at `now`, if it is laid out; `here` is how it
    /// is at rest.
    pub fn pose(&self, id: WindowId, now: Instant, here: Pose) -> Option<Pose> {
        self.places
            .iter()
            .find(|place| place.id == id)
            .map(|place| place.motion.pose(now, here))
    }

    pub fn selected(&self) -> Option<WindowId> {
        self.selected.filter(|_| self.active)
    }

    /// The windows laid out and where, without the selected one's lift.
    pub fn places(&self) -> Vec<(WindowId, Rectangle<i32, Logical>)> {
        self.places
            .iter()
            .map(|place| (place.id, place.frame))
            .collect()
    }

    pub fn animating(&self, now: Instant) -> bool {
        !self.shown.done(now) || self.places.iter().any(|place| !place.motion.done(now))
    }

    /// Whether it has closed and every window is back.
    pub fn over(&self, now: Instant) -> bool {
        !self.active && !self.animating(now)
    }

    fn place_at(&self, point: Point<f64, Logical>) -> Option<WindowId> {
        self.places
            .iter()
            .find(|place| place.frame.to_f64().contains(point))
            .map(|place| place.id)
    }

    fn index_of(&self, id: Option<WindowId>) -> Option<usize> {
        let id = id?;
        self.places.iter().position(|place| place.id == id)
    }

    fn step(&self, by: isize) -> Option<WindowId> {
        let Some(current) = self.index_of(self.selected) else {
            return self.places.first().map(|place| place.id);
        };
        let range = &self.places[current].output;
        let next = current.checked_add_signed(by)?;
        range.contains(&next).then(|| self.places[next].id)
    }

    fn step_row(&self, by: isize) -> Option<WindowId> {
        let Some(current) = self.index_of(self.selected) else {
            return self.places.first().map(|place| place.id);
        };
        let place = &self.places[current];
        let row = place.row.checked_add_signed(by)?;
        let across = center(place.frame).x;
        self.places[place.output.clone()]
            .iter()
            .filter(|other| other.row == row)
            .min_by(|a, b| {
                let distance = |other: &&Place| (center(other.frame).x - across).abs();
                distance(a).total_cmp(&distance(b))
            })
            .map(|other| other.id)
    }
}

impl State {
    pub fn toggle_overview(&mut self) {
        if self
            .shell
            .overview
            .as_ref()
            .is_some_and(|overview| overview.active)
        {
            self.close_overview(None);
        } else {
            self.open_overview();
        }
    }

    pub fn open_overview(&mut self) {
        if self.locked()
            || self
                .shell
                .overview
                .as_ref()
                .is_some_and(|overview| overview.active)
        {
            return;
        }
        let now = Instant::now();
        let shown = self
            .shell
            .overview
            .take()
            .map_or_else(Ramp::default, |overview| overview.shown);
        let speed = self.overview_speed();
        self.shell.overview = Some(Overview {
            active: true,
            places: Vec::new(),
            selected: None,
            pressed: false,
            shown: shown.toward(1.0, now, speed),
            title: None,
            dim: Id::new(),
            highlight: Id::new(),
        });
        self.lay_out_overview();
        self.select(self.focused());
        self.repoint(InputTime::now());
    }

    /// Closes it, giving the keyboard to the window chosen, if any; the
    /// windows go back to where they are.
    pub fn close_overview(&mut self, chosen: Option<WindowId>) {
        let now = Instant::now();
        let speed = self.overview_speed();
        let rests: Vec<(WindowId, Pose)> = self
            .shell
            .windows
            .iter()
            .map(|window| (window.id, window.pose(now)))
            .collect();
        let Some(overview) = self
            .shell
            .overview
            .as_mut()
            .filter(|overview| overview.active)
        else {
            return;
        };
        overview.active = false;
        overview.selected = None;
        overview.title = None;
        overview.shown = overview.shown.toward(0.0, now, speed);
        for place in &mut overview.places {
            if let Some((_, rest)) = rests.iter().find(|(id, _)| *id == place.id) {
                let from = place.motion.pose(now, *rest);
                place.motion = Motion::new(Kind::Spread, from, None, now, speed);
            }
        }
        if let Some(chosen) = chosen {
            self.focus(Some(chosen));
        }
        self.repoint(InputTime::now());
    }

    pub(crate) fn overview_forget(&mut self, id: WindowId) {
        let Some(overview) = self
            .shell
            .overview
            .as_mut()
            .filter(|overview| overview.active)
        else {
            return;
        };
        if overview.index_of(Some(id)).is_none() {
            return;
        }
        overview.places.retain(|place| place.id != id);
        let selected = overview.selected.take().filter(|&selected| selected != id);
        self.lay_out_overview();
        self.select(selected);
    }

    pub(crate) fn overview_active(&self) -> bool {
        self.shell
            .overview
            .as_ref()
            .is_some_and(|overview| overview.active)
    }

    pub(crate) fn overview_hover(&mut self, point: Point<f64, Logical>) {
        let hovered = self
            .shell
            .overview
            .as_ref()
            .and_then(|overview| overview.place_at(point));
        if hovered.is_some() {
            self.select(hovered);
        }
    }

    /// A window clicked is chosen, and a click beside every window goes
    /// back; on release, so the release does not reach the window chosen.
    pub(crate) fn overview_button(&mut self, pressed: bool) {
        let point = self.shell.pointer;
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        if pressed {
            overview.pressed = true;
        } else if std::mem::take(&mut overview.pressed) {
            let chosen = overview.place_at(point);
            self.close_overview(chosen);
        }
    }

    pub(crate) fn overview_key(&mut self, keysym: Keysym) {
        let Some(overview) = self.shell.overview.as_ref() else {
            return;
        };
        let selected = overview.selected;
        match keysym {
            Keysym::Escape => self.close_overview(None),
            Keysym::Return | Keysym::KP_Enter | Keysym::space => self.close_overview(selected),
            Keysym::Right | Keysym::Tab => self.select_some(overview.step(1)),
            Keysym::Left | Keysym::ISO_Left_Tab => self.select_some(overview.step(-1)),
            Keysym::Down => self.select_some(overview.step_row(1)),
            Keysym::Up => self.select_some(overview.step_row(-1)),
            _ => {}
        }
    }

    fn select_some(&mut self, id: Option<WindowId>) {
        if id.is_some() {
            self.select(id);
        }
    }

    fn overview_speed(&self) -> f64 {
        let animations = self.shell.desktop.animations;
        if animations.enabled {
            animations.speed
        } else {
            f64::INFINITY
        }
    }

    fn lay_out_overview(&mut self) {
        let now = Instant::now();
        let speed = self.overview_speed();
        let mut laid = Vec::new();
        for output in &self.shell.outputs {
            let area = output_area(output);
            let windows: Vec<(WindowId, Rectangle<i32, Logical>)> = self
                .shell
                .windows
                .iter()
                .filter(|window| {
                    self.shell.shows(window) && area.to_f64().contains(center(window.frame()))
                })
                .map(|window| (window.id, window.frame()))
                .collect();
            let usable = usable_area(output);
            let inset = Rectangle::new(
                usable.loc + Point::from((MARGIN, MARGIN)),
                (
                    (usable.size.w - 2 * MARGIN).max(1),
                    (usable.size.h - 2 * MARGIN).max(1),
                )
                    .into(),
            );
            let first = laid.len();
            let placed = lay_out(&windows, inset);
            let range = first..first + placed.len();
            laid.extend(
                placed
                    .into_iter()
                    .map(|(id, frame, row)| (id, frame, range.clone(), row)),
            );
        }
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let old = std::mem::take(&mut overview.places);
        for (id, frame, output, row) in laid {
            let Some(window) = self.shell.windows.iter().find(|window| window.id == id) else {
                continue;
            };
            let rest = window.pose(now);
            let from = old
                .iter()
                .find(|place| place.id == id)
                .map_or(rest, |place| place.motion.pose(now, rest));
            let to = placed_pose(frame.to_f64());
            overview.places.push(Place {
                id,
                frame,
                output,
                row,
                motion: Motion::new(Kind::Spread, from, Some(to), now, speed),
            });
        }
    }

    fn select(&mut self, id: Option<WindowId>) {
        let now = Instant::now();
        let speed = self.overview_speed();
        let look = self.shell.desktop.look.clone();
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let id = id.filter(|&id| overview.index_of(Some(id)).is_some());
        if id == overview.selected {
            return;
        }
        let previous = std::mem::replace(&mut overview.selected, id);
        for (changed, lifted) in [(previous, false), (id, true)] {
            let Some(index) = overview.index_of(changed) else {
                continue;
            };
            let Some(window) = self
                .shell
                .windows
                .iter()
                .find(|window| Some(window.id) == changed)
            else {
                continue;
            };
            let place = &mut overview.places[index];
            let from = place.motion.pose(now, window.pose(now));
            let frame = if lifted {
                lift(place.frame.to_f64())
            } else {
                place.frame.to_f64()
            };
            place.motion = Motion::new(Kind::Spread, from, Some(placed_pose(frame)), now, speed);
        }
        overview.title = id
            .and_then(|id| self.shell.windows.iter().find(|window| window.id == id))
            .map(Window::title)
            .filter(|title| !title.is_empty())
            .map(|title| draw_title(&title, &look.title_font));
    }
}

fn placed_pose(frame: Rectangle<f64, Logical>) -> Pose {
    Pose {
        frame,
        alpha: 1.0,
        round: 1.0,
        whole: true,
    }
}

fn lift(frame: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
    let reach = GAP / 2.0 - HIGHLIGHT - 1.0;
    let longest = frame.size.w.max(frame.size.h).max(1.0);
    grown(frame, LIFT.min(1.0 + 2.0 * reach / longest))
}

fn grown(frame: Rectangle<f64, Logical>, scale: f64) -> Rectangle<f64, Logical> {
    let size = frame.size.to_point().upscale(scale).to_size();
    Rectangle::new(
        frame.loc + (frame.size.to_point() - size.to_point()).downscale(2.0),
        size,
    )
}

fn lay_out(
    windows: &[(WindowId, Rectangle<i32, Logical>)],
    area: Rectangle<i32, Logical>,
) -> Vec<(WindowId, Rectangle<i32, Logical>, usize)> {
    type Row = Vec<(WindowId, Rectangle<i32, Logical>)>;
    if windows.is_empty() {
        return Vec::new();
    }
    let mut sorted = windows.to_vec();
    sorted.sort_by(|a, b| center(a.1).y.total_cmp(&center(b.1).y));
    let total: f64 = sorted
        .iter()
        .map(|(_, frame)| f64::from(frame.size.w))
        .sum();
    let split = |wanted: usize| -> Vec<Row> {
        let mut rows: Vec<Row> = vec![Vec::new(); wanted];
        let mut before = 0.0;
        for &(id, frame) in &sorted {
            let width = f64::from(frame.size.w);
            let row = ((before + width / 2.0) / (total / wanted as f64)) as usize;
            rows[row.min(wanted - 1)].push((id, frame));
            before += width;
        }
        rows.retain(|row| !row.is_empty());
        rows
    };
    let tallest = |row: &Row| row.iter().map(|(_, frame)| frame.size.h).max().unwrap_or(0);
    let area_f = area.to_f64();
    let scale_of = |rows: &[Row]| {
        let mut scale: f64 = 1.0;
        let mut height = 0.0;
        for row in rows {
            let width: f64 = row.iter().map(|(_, frame)| f64::from(frame.size.w)).sum();
            let room = area_f.size.w - GAP * (row.len() as f64 - 1.0);
            scale = scale.min(room / width.max(1.0));
            height += f64::from(tallest(row));
        }
        let room = area_f.size.h - ROW_GAP * (rows.len() as f64 - 1.0);
        scale.min(room / height.max(1.0))
    };
    let (rows, scale) = (1..=sorted.len())
        .map(|wanted| {
            let rows = split(wanted);
            let scale = scale_of(&rows);
            (rows, scale)
        })
        .fold((Vec::new(), -1.0), |best, tried| {
            if tried.1 > best.1 { tried } else { best }
        });

    let height = ROW_GAP * (rows.len() as f64 - 1.0)
        + rows
            .iter()
            .map(|row| f64::from(tallest(row)) * scale)
            .sum::<f64>();
    let mut top = area_f.loc.y + (area_f.size.h - height) / 2.0;
    let mut placed = Vec::new();
    for (index, mut row) in rows.into_iter().enumerate() {
        row.sort_by(|a, b| center(a.1).x.total_cmp(&center(b.1).x));
        let width = GAP * (row.len() as f64 - 1.0)
            + row
                .iter()
                .map(|(_, frame)| f64::from(frame.size.w) * scale)
                .sum::<f64>();
        let row_height = f64::from(tallest(&row)) * scale;
        let mut left = area_f.loc.x + (area_f.size.w - width) / 2.0;
        for (id, frame) in row {
            let (w, h) = (
                f64::from(frame.size.w) * scale,
                f64::from(frame.size.h) * scale,
            );
            let at = Rectangle::new(
                (
                    left.round() as i32,
                    (top + (row_height - h) / 2.0).round() as i32,
                )
                    .into(),
                (w.round() as i32, h.round() as i32).into(),
            );
            placed.push((id, at, index));
            left += w + GAP;
        }
        top += row_height + ROW_GAP;
    }
    placed
}

pub(crate) fn draw_title(title: &str, font: &str) -> Title {
    let measure =
        cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).expect("a one pixel image");
    let context = cairo::Context::new(&measure).expect("a context on an image");
    let layout = pangocairo::functions::create_layout(&context);
    pangocairo::functions::context_set_resolution(&layout.context(), 96.0);
    layout.context_changed();
    layout.set_font_description(Some(&pangocairo::pango::FontDescription::from_string(font)));
    layout.set_text(title);
    layout.set_single_paragraph_mode(true);
    layout.set_ellipsize(pangocairo::pango::EllipsizeMode::End);
    layout.set_width(
        ((TITLE_MAX_WIDTH - 2.0 * TITLE_PAD_X) * f64::from(pangocairo::pango::SCALE)) as i32,
    );
    let (text_width, text_height) = layout.pixel_size();
    let width = (f64::from(text_width) + 2.0 * TITLE_PAD_X).ceil() as i32;
    let height = (f64::from(text_height) + 2.0 * TITLE_PAD_Y).ceil() as i32;

    let (text_width, text_height) = (text_width.max(1), text_height.max(1));
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, text_width, text_height)
        .expect("a title-sized image");
    {
        let cr = cairo::Context::new(&surface).expect("a context on an image");
        pangocairo::functions::update_layout(&cr, &layout);
        cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
        pangocairo::functions::show_layout(&cr, &layout);
    }
    surface.flush();
    let data = surface.data().expect("the only reference to the image");
    Title {
        text: MemoryRenderBuffer::from_slice(
            &data,
            Fourcc::Argb8888,
            (text_width, text_height),
            1,
            Transform::Normal,
            None,
        ),
        size: (width, height).into(),
        pill: Id::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_window_lifts_no_further_than_small_ones() {
        let small = Rectangle::new((0.0, 0.0).into(), (200.0, 150.0).into());
        let large = Rectangle::new((0.0, 0.0).into(), (1800.0, 1000.0).into());
        for frame in [small, large] {
            let lifted = lift(frame);
            let reach = frame.loc.x - lifted.loc.x;
            assert!(reach > 0.0 && reach + HIGHLIGHT < GAP / 2.0, "{reach}");
        }
    }

    fn frame(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn windows_are_laid_out_apart_within_the_area_at_one_scale() {
        let windows = [
            (WindowId(1), frame(0, 0, 400, 300)),
            (WindowId(2), frame(0, 0, 300, 400)),
            (WindowId(3), frame(0, 0, 600, 250)),
        ];
        let area = frame(48, 48, 864, 544);
        let placed = lay_out(&windows, area);
        assert_eq!(placed.len(), 3);
        for (id, at, _) in &placed {
            assert!(area.contains_rect(*at), "{id:?} at {at:?}");
            for (other, elsewhere, _) in &placed {
                assert!(
                    id == other || !at.overlaps(*elsewhere),
                    "{id:?} over {other:?}"
                );
            }
        }
        let scales: Vec<f64> = placed
            .iter()
            .map(|(id, at, _)| {
                let (_, original) = windows.iter().find(|(window, _)| window == id).unwrap();
                f64::from(at.size.w) / f64::from(original.size.w)
            })
            .collect();
        assert!(
            scales.iter().all(|scale| (scale - scales[0]).abs() < 0.01),
            "{scales:?}"
        );
    }

    #[test]
    fn a_window_alone_keeps_its_size() {
        let placed = lay_out(
            &[(WindowId(1), frame(0, 0, 300, 200))],
            frame(0, 0, 1000, 800),
        );
        assert_eq!(placed[0].1, frame(350, 300, 300, 200));
    }

    #[test]
    fn wide_windows_go_in_rows() {
        let windows: Vec<_> = (0..4)
            .map(|index: i32| {
                (
                    WindowId(index.unsigned_abs()),
                    frame(0, index * 10, 800, 300),
                )
            })
            .collect();
        let placed = lay_out(&windows, frame(0, 0, 1000, 800));
        let rows: std::collections::HashSet<usize> =
            placed.iter().map(|(_, _, row)| *row).collect();
        assert!(rows.len() > 1);
    }
}
