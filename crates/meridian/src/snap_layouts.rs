//! Snap layouts: the pointer resting on a window's maximize button brings up,
//! under it, the ways the window can lie on its output: halves, thirds and
//! quarters. The part clicked lays the window there.

use std::time::{Duration, Instant};

use crate::{
    animation::{Animated, Spring},
    geometry::{Logical, Point, Rectangle},
    outputs::Output,
    render::CardIds,
    scene::Id,
    settings::{TileGaps, WindowButton},
    shell::output_area,
    state::State,
    tiling::Tile,
    titlebar::Titlebar,
    window::{WindowId, center},
};

/// How long the pointer rests on the button before the layouts show.
const SHOW_AFTER: Duration = Duration::from_millis(400);
const LAYOUTS: [&[Tile]; 5] = [
    &[Tile::LEFT, Tile::RIGHT],
    &[Tile::LEFT_TWO_THIRDS, Tile::RIGHT_THIRD],
    &[Tile::LEFT_THIRD, Tile::RIGHT_TWO_THIRDS],
    &[Tile::LEFT_THIRD, Tile::MIDDLE_THIRD, Tile::RIGHT_THIRD],
    &[
        Tile::TOP_LEFT,
        Tile::TOP_RIGHT,
        Tile::BOTTOM_LEFT,
        Tile::BOTTOM_RIGHT,
    ],
];
const LAYOUT_WIDTH: i32 = 72;
const LAYOUT_HEIGHT: i32 = 45;
const PADDING: f64 = 10.0;
const SPACING: f64 = 10.0;
const PART_GAP: f64 = 2.0;
const DROP: f64 = 4.0;
pub const PANEL_RADIUS: f64 = 16.0;
pub const PART_RADIUS: f64 = 4.0;
/// Premultiplied, on the switcher's panel color.
pub const PART_COLOR: [f32; 4] = [0.55, 0.55, 0.57, 1.0];

/// The pointer on a maximize button, and the layouts once it stayed there.
#[derive(Debug)]
pub struct SnapLayouts {
    pub window: WindowId,
    pub output: Output,
    button: Rectangle<f64, Logical>,
    since: Instant,
    fade: Animated,
    /// In the layout.
    pub panel: Rectangle<f64, Logical>,
    pub parts: Vec<Part>,
    pub hovered: Option<usize>,
    pub card: CardIds,
}

/// A part of a layout's picture, which lays the window over that tile.
#[derive(Debug)]
pub struct Part {
    pub tile: Tile,
    /// In the layout.
    pub area: Rectangle<f64, Logical>,
    pub id: Id,
}

impl SnapLayouts {
    fn new(
        window: WindowId,
        output: Output,
        button: Rectangle<f64, Logical>,
        since: Instant,
        spring: Spring,
    ) -> Self {
        let panel = panel_under(button, output_area(&output).to_f64());
        Self {
            window,
            output,
            button,
            since,
            fade: Animated::at(0.0).toward(1.0, spring, since + SHOW_AFTER),
            panel,
            parts: parts(panel),
            hovered: None,
            card: CardIds::new(),
        }
    }

    pub fn shown(&self, now: Instant) -> bool {
        now.duration_since(self.since) >= SHOW_AFTER
    }

    /// How much of them shows, from 0 to 1.
    pub fn alpha(&self, now: Instant) -> f32 {
        if self.shown(now) {
            self.fade.value(now).clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.shown(now) && !self.fade.done(now)
    }

    /// When this panel will start fading in, while still in its initial delay.
    pub fn shows_at(&self, now: Instant) -> Option<Instant> {
        (!self.shown(now)).then_some(self.since + SHOW_AFTER)
    }

    fn holds(&self, point: Point<f64, Logical>, now: Instant) -> bool {
        if self.button.contains(point) {
            return true;
        }
        let top = self.button.loc.y + self.button.size.h;
        let between = Rectangle::new(
            (self.panel.loc.x, top).into(),
            (self.panel.size.w, self.panel.loc.y - top).into(),
        );
        self.shown(now) && (self.panel.contains(point) || between.contains(point))
    }

    fn part_at(&self, point: Point<f64, Logical>) -> Option<usize> {
        self.parts.iter().position(|part| part.area.contains(point))
    }
}

fn panel_under(
    button: Rectangle<f64, Logical>,
    output: Rectangle<f64, Logical>,
) -> Rectangle<f64, Logical> {
    let count = LAYOUTS.len() as f64;
    let width = 2.0 * PADDING + count * f64::from(LAYOUT_WIDTH) + (count - 1.0) * SPACING;
    let height = 2.0 * PADDING + f64::from(LAYOUT_HEIGHT);
    let x = (button.loc.x + button.size.w / 2.0 - width / 2.0)
        .min(output.loc.x + output.size.w - width)
        .max(output.loc.x);
    let y = (button.loc.y + button.size.h + DROP)
        .min(output.loc.y + output.size.h - height)
        .max(output.loc.y);
    Rectangle::new((x, y).into(), (width, height).into())
}

fn parts(panel: Rectangle<f64, Logical>) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut x = panel.loc.x + PADDING;
    for layout in LAYOUTS {
        let picture = Rectangle::new((0, 0).into(), (LAYOUT_WIDTH, LAYOUT_HEIGHT).into());
        for &tile in layout {
            let area = tile.area(picture, TileGaps::default()).to_f64();
            parts.push(Part {
                tile,
                area: Rectangle::new(
                    (
                        x + area.loc.x + PART_GAP / 2.0,
                        panel.loc.y + PADDING + area.loc.y + PART_GAP / 2.0,
                    )
                        .into(),
                    (area.size.w - PART_GAP, area.size.h - PART_GAP).into(),
                ),
                id: Id::new(),
            });
        }
        x += f64::from(LAYOUT_WIDTH) + SPACING;
    }
    parts
}

impl State {
    pub(crate) fn snap_layouts_hover(&mut self, point: Point<f64, Logical>) {
        let now = Instant::now();
        if let Some(layouts) = &mut self.shell.snap_layouts {
            if layouts.holds(point, now) {
                layouts.hovered = layouts.part_at(point).filter(|_| layouts.shown(now));
                return;
            }
            self.let_snap_layouts_go();
        }
        if !self.shell.desktop.behaviour.snap_layouts || self.locked() {
            return;
        }
        let Some((id, WindowButton::Maximize)) = self.titlebar_button_under(point) else {
            return;
        };
        let Some(window) = self.shell.window(id).filter(|window| !window.fullscreen()) else {
            return;
        };
        let look = &self.shell.desktop.look;
        let Some(button) =
            Titlebar::button_area(look, window.frame().size.w, WindowButton::Maximize)
        else {
            return;
        };
        let button = Rectangle::new(button.loc + window.location.to_f64(), button.size);
        let Some(output) = self.output_at(center(window.frame())) else {
            return;
        };
        let quick = self.shell.desktop.animations.spring(Spring::QUICK);
        self.shell.snap_layouts_leaving = None;
        self.shell.snap_layouts = Some(SnapLayouts::new(id, output, button, now, quick));
        self.frame_at(now + SHOW_AFTER);
    }

    pub(crate) fn let_snap_layouts_go(&mut self) {
        let Some(mut layouts) = self.shell.snap_layouts.take() else {
            return;
        };
        let now = Instant::now();
        let quick = self.shell.desktop.animations.spring(Spring::QUICK);
        if layouts.alpha(now) > 0.0 {
            layouts.fade = layouts.fade.toward(0.0, quick, now);
            self.shell.snap_layouts_leaving = Some(layouts);
        }
    }

    pub(crate) fn snap_layouts_press(&mut self, point: Point<f64, Logical>) -> bool {
        let Some(layouts) = self.shell.snap_layouts.as_ref() else {
            return false;
        };
        let on_panel = layouts.shown(Instant::now()) && layouts.panel.contains(point);
        let (window, output) = (layouts.window, layouts.output.clone());
        let tile = layouts
            .part_at(point)
            .map(|index| layouts.parts[index].tile);
        self.let_snap_layouts_go();
        if !on_panel {
            return false;
        }
        if let Some(tile) = tile {
            self.tile(window, &output, tile);
            self.focus(Some(window));
        }
        true
    }

    pub(crate) fn snap_layouts_under(&self, point: Point<f64, Logical>) -> bool {
        self.shell
            .snap_layouts
            .as_ref()
            .is_some_and(|layouts| layouts.shown(Instant::now()) && layouts.panel.contains(point))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_hangs_under_the_button_and_stays_on_the_output() {
        let output = Rectangle::new((0.0, 0.0).into(), (1000.0, 800.0).into());
        let button = Rectangle::new((500.0, 6.0).into(), (28.0, 28.0).into());
        let panel = panel_under(button, output);
        assert!((panel.loc.y - 38.0).abs() < 1e-9);
        assert!((panel.loc.x + panel.size.w / 2.0 - 514.0).abs() < 1e-9);
        let near_edge = Rectangle::new((960.0, 6.0).into(), (28.0, 28.0).into());
        let panel = panel_under(near_edge, output);
        assert!((panel.loc.x + panel.size.w - 1000.0).abs() < 1e-9);
    }

    #[test]
    fn every_part_of_every_layout_is_on_the_panel_and_apart() {
        let panel = panel_under(
            Rectangle::new((500.0, 6.0).into(), (28.0, 28.0).into()),
            Rectangle::new((0.0, 0.0).into(), (1000.0, 800.0).into()),
        );
        let parts = parts(panel);
        assert_eq!(
            parts.len(),
            LAYOUTS.iter().map(|layout| layout.len()).sum::<usize>()
        );
        for (index, part) in parts.iter().enumerate() {
            assert!(panel.contains_rect(part.area), "{:?}", part.tile);
            for other in &parts[index + 1..] {
                assert!(
                    !part.area.overlaps(other.area),
                    "{:?} {:?}",
                    part.tile,
                    other.tile
                );
            }
        }
    }

    #[test]
    fn delayed_snap_layouts_does_not_animate_during_show_after_delay() {
        let output = Output::new(
            "TEST-1".to_owned(),
            crate::outputs::PhysicalProperties {
                size: (0, 0).into(),
                subpixel: crate::outputs::Subpixel::Unknown,
                make: String::new(),
                model: String::new(),
                serial_number: String::new(),
            },
        );
        output.change_current_state(
            Some(crate::outputs::Mode {
                size: (1000, 800).into(),
                refresh: 60_000,
            }),
            None,
            None,
            Some((0, 0).into()),
        );
        let since = Instant::now();
        let layouts = SnapLayouts::new(
            WindowId(1),
            output,
            Rectangle::new((500.0, 6.0).into(), (28.0, 28.0).into()),
            since,
            Spring::QUICK,
        );
        // During the 400 ms delay, animating() is false and shows_at() schedules one wakeup.
        assert!(!layouts.animating(since));
        assert!(!layouts.animating(since + SHOW_AFTER.saturating_sub(Duration::from_millis(1))));
        assert_eq!(layouts.shows_at(since), Some(since + SHOW_AFTER));
        // Once SHOW_AFTER elapses, animating() is true and shows_at() is None.
        assert!(layouts.animating(since + SHOW_AFTER));
        assert_eq!(layouts.shows_at(since + SHOW_AFTER), None);
    }
}
