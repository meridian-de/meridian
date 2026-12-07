//! The window switcher: while the modifiers of the shortcut that opened it
//! are held, the windows of the workspace shown, most recently used first,
//! in a row of live pictures over the output with the pointer. The one to
//! switch to is highlighted, with its title under the row; letting the
//! modifiers go switches to it. A quick switch is over before the row shows;
//! held longer, the row fades in, and out again once let go.

use std::time::{Duration, Instant};

use meridian_vulkan::Texture;

use crate::{
    animation::{Animated, AnimatedRect, Spring},
    geometry::{Logical, Point, Rectangle, Size},
    glass::{CardGlass, Glass},
    layers::usable_area,
    outputs::Output,
    overview::{DARK_INK, Title, WHITE_INK, set_title},
    render::CardIds,
    scene::Id,
    seat::keyboard::{Keysym, ModifiersState},
    settings::Modifiers,
    state::State,
    window::{Window, WindowId},
};

/// How long the shortcut is held before the row shows.
const SHOW_AFTER: Duration = Duration::from_millis(120);
/// The box each picture is fitted into, at most.
const SLOT_WIDTH: f64 = 200.0;
const SLOT_HEIGHT: f64 = 150.0;
const GAP: f64 = 12.0;
const PADDING: f64 = 20.0;
const TITLE_ROOM: f64 = 36.0;
const MARGIN: f64 = 48.0;
/// How far the highlight reaches out around a slot.
pub const HIGHLIGHT: f64 = 8.0;
pub const HIGHLIGHT_RADIUS: f64 = 14.0;
pub const PANEL_RADIUS: f64 = 28.0;

#[derive(Debug)]
pub struct Switcher {
    windows: Vec<WindowId>,
    selected: usize,
    held: Modifiers,
    pub output: Output,
    opened: Instant,
    fade: Animated,
    /// The highlight, on its way to the picture selected.
    pub highlight: AnimatedRect,
    pressed: bool,
    /// In the layout.
    pub panel: Rectangle<f64, Logical>,
    /// In the order of the windows.
    pub thumbnails: Vec<Thumbnail>,
    pub title: Option<Title>,
    pub card: CardIds,
    pub highlight_id: Id,
    /// Of the highlight's rim on glass.
    pub highlight_rim_id: Id,
}

/// A window's picture in the row.
#[derive(Debug)]
pub struct Thumbnail {
    pub window: WindowId,
    /// The box it is fitted into, and where the picture is in it, in the
    /// layout.
    pub slot: Rectangle<f64, Logical>,
    pub frame: Rectangle<f64, Logical>,
    pub texture: Option<Texture>,
    /// New with each picture, for the output to see it changed.
    pub element: Id,
    drawn: Option<(u64, u64)>,
}

impl Switcher {
    pub fn shown(&self, now: Instant) -> bool {
        now.duration_since(self.opened) >= SHOW_AFTER
    }

    /// How much of it shows, from 0 to 1.
    pub fn alpha(&self, now: Instant) -> f32 {
        if self.shown(now) {
            self.fade.value(now).clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.shown(now) && (!self.fade.done(now) || !self.highlight.done(now))
    }

    /// When this switcher will start fading in, while still in its initial delay.
    pub fn shows_at(&self, now: Instant) -> Option<Instant> {
        (!self.shown(now)).then_some(self.opened + SHOW_AFTER)
    }

    /// Drops cached GPU thumbnails so they are redrawn on a recreated device.
    pub fn drop_gpu_caches(&mut self) {
        for thumbnail in &mut self.thumbnails {
            thumbnail.texture = None;
            thumbnail.drawn = None;
        }
    }

    /// The glass under the panel, as under the shell's cards, in `look`.
    pub fn glass(&self, look: &crate::settings::Look) -> Glass {
        let radius = look.rounded(PANEL_RADIUS).round() as i32;
        CardGlass::of(look.dark).under(self.panel.size.to_i32_round(), radius)
    }

    pub fn selected_slot(&self) -> Option<Rectangle<f64, Logical>> {
        self.thumbnails
            .get(self.selected)
            .map(|thumbnail| thumbnail.slot)
    }

    fn step(&mut self, by: isize) {
        let count = self.windows.len().cast_signed();
        if count > 0 {
            self.selected = (self.selected.cast_signed() + by)
                .rem_euclid(count)
                .cast_unsigned();
        }
    }

    fn thumbnail_at(&self, point: Point<f64, Logical>) -> Option<usize> {
        self.thumbnails
            .iter()
            .position(|thumbnail| thumbnail.slot.contains(point))
    }
}

fn still_held(held: Modifiers, state: &ModifiersState) -> bool {
    (held.alt && state.alt) || (held.logo && state.logo) || (held.ctrl && state.ctrl)
}

impl State {
    pub(crate) fn switch_windows(&mut self, backward: bool, app_only: bool, held: Modifiers) {
        if self.locked() {
            return;
        }
        let by = if backward { -1 } else { 1 };
        if let Some(switcher) = self.shell.switcher.as_mut() {
            switcher.step(by);
            self.title_switcher();
            return;
        }
        let windows = self.switchable(app_only);
        let selected = match windows.len() {
            0 => return,
            1 => 0,
            count if backward => count - 1,
            _ => 1,
        };
        let held = Modifiers {
            shift: false,
            ..held
        };
        if held == Modifiers::default() {
            self.focus(Some(windows[selected]));
            return;
        }
        let Some(output) = self.output_at(self.shell.pointer) else {
            return;
        };
        self.close_overview(None);
        let (panel, thumbnails) = self.lay_out_switcher(&output, &windows);
        let opened = Instant::now();
        let quick = self.shell.desktop.animations.spring(Spring::QUICK);
        let selected_slot = thumbnails
            .get(selected)
            .map(|thumbnail| thumbnail.slot)
            .unwrap_or_default();
        self.shell.switcher_leaving = None;
        self.shell.switcher = Some(Switcher {
            windows,
            selected,
            held,
            output,
            opened,
            fade: Animated::at(0.0).toward(1.0, quick, opened + SHOW_AFTER),
            highlight: AnimatedRect::at(selected_slot),
            pressed: false,
            panel,
            thumbnails,
            title: None,
            card: CardIds::new(),
            highlight_id: Id::new(),
            highlight_rim_id: Id::new(),
        });
        self.title_switcher();
        self.frame_at(opened + SHOW_AFTER);
    }

    fn switchable(&self, app_only: bool) -> Vec<WindowId> {
        let app = app_only
            .then(|| {
                let id = self.focused().or_else(|| self.front())?;
                self.shell.window(id).map(Window::app_id)
            })
            .flatten();
        self.shell
            .focus_order
            .iter()
            .copied()
            .filter(|&id| {
                self.shell.window(id).is_some_and(|window| {
                    self.shell.workspaces.shows(window)
                        && !window.swallowed
                        && app.as_ref().is_none_or(|app| window.app_id() == *app)
                })
            })
            .collect()
    }

    fn lay_out_switcher(
        &self,
        output: &Output,
        windows: &[WindowId],
    ) -> (Rectangle<f64, Logical>, Vec<Thumbnail>) {
        let sizes: Vec<Size<f64, Logical>> = windows
            .iter()
            .map(|&id| {
                self.shell
                    .window(id)
                    .map_or_else(Size::default, |window| window.frame().size.to_f64())
            })
            .collect();
        let (panel, places) = lay_out(usable_area(output).to_f64(), &sizes);
        let thumbnails = windows
            .iter()
            .zip(places)
            .map(|(&window, (slot, frame))| Thumbnail {
                window,
                slot,
                frame,
                texture: None,
                element: Id::new(),
                drawn: None,
            })
            .collect();
        (panel, thumbnails)
    }

    fn title_switcher(&mut self) {
        let font = self.shell.desktop.look.title_font.clone();
        let ink = if self.shell.desktop.look.dark {
            WHITE_INK
        } else {
            DARK_INK
        };
        let Some(switcher) = self.shell.switcher.as_ref() else {
            return;
        };
        let title = switcher
            .windows
            .get(switcher.selected)
            .and_then(|&id| self.shell.window(id))
            .map(Window::title)
            .filter(|title| !title.is_empty())
            .map(|title| set_title(&self.shell.typesetter, &title, &font, ink));
        let quick = self.shell.desktop.animations.travel(Spring::QUICK);
        if let Some(switcher) = self.shell.switcher.as_mut() {
            switcher.title = title;
            if let Some(slot) = switcher.selected_slot() {
                switcher.highlight = switcher.highlight.toward(slot, quick, Instant::now());
            }
        }
    }

    pub(crate) fn close_switcher(&mut self, choose: bool) {
        let Some(mut switcher) = self.shell.switcher.take() else {
            return;
        };
        if choose && let Some(&id) = switcher.windows.get(switcher.selected) {
            self.focus(Some(id));
        }
        let now = Instant::now();
        let quick = self.shell.desktop.animations.spring(Spring::QUICK);
        if switcher.alpha(now) > 0.0 {
            switcher.fade = switcher.fade.toward(0.0, quick, now);
            self.shell.switcher_leaving = Some(switcher);
        }
    }

    pub(crate) fn switcher_modifiers(&mut self, state: &ModifiersState) {
        if self
            .shell
            .switcher
            .as_ref()
            .is_some_and(|switcher| !still_held(switcher.held, state))
        {
            self.close_switcher(true);
        }
    }

    pub(crate) fn switcher_open(&self) -> bool {
        self.shell.switcher.is_some()
    }

    pub(crate) fn switcher_shown(&self) -> bool {
        self.shell
            .switcher
            .as_ref()
            .is_some_and(|switcher| switcher.shown(Instant::now()))
    }

    pub(crate) fn switcher_key(&mut self, keysym: Keysym) {
        let Some(switcher) = self.shell.switcher.as_mut() else {
            return;
        };
        match keysym {
            Keysym::Escape => {
                self.close_switcher(false);
                return;
            }
            Keysym::Return | Keysym::KP_Enter | Keysym::space => {
                self.close_switcher(true);
                return;
            }
            Keysym::Right | Keysym::Tab => switcher.step(1),
            Keysym::Left | Keysym::ISO_Left_Tab => switcher.step(-1),
            Keysym::Home => switcher.selected = 0,
            Keysym::End => switcher.selected = switcher.windows.len().saturating_sub(1),
            _ => return,
        }
        self.title_switcher();
    }

    pub(crate) fn switcher_hover(&mut self, point: Point<f64, Logical>) {
        let Some(switcher) = self.shell.switcher.as_mut() else {
            return;
        };
        if let Some(index) = switcher.thumbnail_at(point)
            && index != switcher.selected
        {
            switcher.selected = index;
            self.title_switcher();
        }
    }

    /// A picture clicked is switched to, and a click beside every picture
    /// goes back; on release, so the release does not reach the window.
    pub(crate) fn switcher_button(&mut self, pressed: bool) {
        let point = self.shell.pointer;
        let Some(switcher) = self.shell.switcher.as_mut() else {
            return;
        };
        if pressed {
            switcher.pressed = true;
        } else if std::mem::take(&mut switcher.pressed) {
            match switcher.thumbnail_at(point) {
                Some(index) => {
                    switcher.selected = index;
                    self.close_switcher(true);
                }
                None => self.close_switcher(false),
            }
        }
    }

    pub(crate) fn switcher_forget(&mut self, id: WindowId) {
        let Some(switcher) = self.shell.switcher.as_mut() else {
            return;
        };
        let Some(index) = switcher.windows.iter().position(|&window| window == id) else {
            return;
        };
        switcher.windows.remove(index);
        if switcher.windows.is_empty() {
            self.close_switcher(false);
            return;
        }
        if switcher.selected > index || switcher.selected == switcher.windows.len() {
            switcher.selected -= 1;
        }
        let (output, windows) = (switcher.output.clone(), switcher.windows.clone());
        let (panel, thumbnails) = self.lay_out_switcher(&output, &windows);
        if let Some(switcher) = self.shell.switcher.as_mut() {
            switcher.panel = panel;
            switcher.thumbnails = thumbnails;
        }
        self.title_switcher();
    }

    pub(crate) fn draw_switcher(&mut self) {
        let Some(mut switcher) = self
            .shell
            .switcher
            .take_if(|switcher| switcher.shown(Instant::now()))
        else {
            return;
        };
        let scale = switcher.output.current_scale();
        let icons = self.backend.gpu().assets.theme_icons.taken();
        for thumbnail in &mut switcher.thumbnails {
            let Some(commits) = self
                .shell
                .window(thumbnail.window)
                .map(|window| (window.commits, icons))
            else {
                continue;
            };
            if thumbnail.drawn == Some(commits) {
                continue;
            }
            let size = thumbnail.frame.size.upscale(scale).to_i32_round();
            if self.backend.gpu_mut().draw_picture_texture(
                &mut self.shell,
                thumbnail.window,
                size,
                &mut thumbnail.texture,
            ) {
                thumbnail.drawn = Some(commits);
                thumbnail.element = Id::new();
            }
        }
        self.shell.switcher = Some(switcher);
    }
}

type Slot = (Rectangle<f64, Logical>, Rectangle<f64, Logical>);

fn lay_out(
    area: Rectangle<f64, Logical>,
    sizes: &[Size<f64, Logical>],
) -> (Rectangle<f64, Logical>, Vec<Slot>) {
    let count = sizes.len() as f64;
    let wanted = count * SLOT_WIDTH + (count - 1.0).max(0.0) * GAP;
    let room = area.size.w - 2.0 * (MARGIN + PADDING);
    let scale = (room / wanted.max(1.0)).clamp(0.1, 1.0);
    let (slot_width, slot_height, gap) = (SLOT_WIDTH * scale, SLOT_HEIGHT * scale, GAP * scale);
    let row = count * slot_width + (count - 1.0).max(0.0) * gap;
    let panel_size: Size<f64, Logical> = (
        row + 2.0 * PADDING,
        slot_height + 2.0 * PADDING + TITLE_ROOM,
    )
        .into();
    let panel = Rectangle::new(
        Point::from((
            (area.loc.x + (area.size.w - panel_size.w) / 2.0).round(),
            (area.loc.y + (area.size.h - panel_size.h) / 2.0).round(),
        )),
        panel_size,
    );
    let places = sizes
        .iter()
        .enumerate()
        .map(|(index, size)| {
            let slot = Rectangle::new(
                Point::from((
                    panel.loc.x + PADDING + index as f64 * (slot_width + gap),
                    panel.loc.y + PADDING,
                )),
                (slot_width, slot_height).into(),
            );
            let fit = (slot_width / size.w.max(1.0))
                .min(slot_height / size.h.max(1.0))
                .min(1.0);
            let picture: Size<f64, Logical> = (
                (size.w * fit).round().max(1.0),
                (size.h * fit).round().max(1.0),
            )
                .into();
            let frame = Rectangle::new(
                Point::from((
                    (slot.loc.x + (slot.size.w - picture.w) / 2.0).round(),
                    (slot.loc.y + (slot.size.h - picture.h) / 2.0).round(),
                )),
                picture,
            );
            (slot, frame)
        })
        .collect();
    (panel, places)
}

/// Where the title's text goes: across the middle of the panel, under the
/// row.
pub fn title_at(panel: Rectangle<f64, Logical>, text: Size<f64, Logical>) -> Point<f64, Logical> {
    let under_row = panel.loc.y + panel.size.h - PADDING - TITLE_ROOM;
    Point::from((
        (panel.loc.x + (panel.size.w - text.w) / 2.0).round(),
        (under_row + (TITLE_ROOM + PADDING - text.h) / 2.0).round(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rectangle<f64, Logical> {
        Rectangle::new((0.0, 32.0).into(), (1280.0, 688.0).into())
    }

    #[test]
    fn pictures_keep_their_shape_inside_their_slots() {
        let sizes = [
            Size::from((800.0, 600.0)),
            Size::from((300.0, 900.0)),
            Size::from((120.0, 80.0)),
        ];
        let (panel, places) = lay_out(area(), &sizes);
        assert!(area().contains_rect(panel));
        for ((slot, frame), size) in places.iter().zip(sizes) {
            assert!(panel.contains_rect(*slot), "{slot:?} outside {panel:?}");
            assert!(slot.contains_rect(*frame), "{frame:?} outside {slot:?}");
            let (shape, kept) = (size.w / size.h, frame.size.w / frame.size.h);
            assert!((shape - kept).abs() / shape < 0.05, "{size:?} as {frame:?}");
        }
        // A small window is not made larger.
        assert_eq!(places[2].1.size, Size::from((120.0, 80.0)));
    }

    #[test]
    fn many_windows_still_fit_across() {
        let sizes = vec![Size::from((800.0, 600.0)); 20];
        let (panel, places) = lay_out(area(), &sizes);
        assert!(area().contains_rect(panel), "{panel:?}");
        for pair in places.windows(2) {
            assert!(!pair[0].0.overlaps(pair[1].0));
        }
    }

    #[test]
    fn delayed_switcher_does_not_animate_during_show_after_delay() {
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
        let opened = Instant::now();
        let switcher = Switcher {
            windows: vec![WindowId(1)],
            selected: 0,
            held: Modifiers::default(),
            output,
            opened,
            fade: Animated::at(0.0).toward(1.0, Spring::QUICK, opened + SHOW_AFTER),
            highlight: AnimatedRect::at(Rectangle::default()),
            pressed: false,
            panel: Rectangle::default(),
            thumbnails: Vec::new(),
            title: None,
            card: CardIds::new(),
            highlight_id: Id::new(),
            highlight_rim_id: Id::new(),
        };
        assert!(!switcher.animating(opened));
        assert!(!switcher.animating(opened + SHOW_AFTER.saturating_sub(Duration::from_millis(1))));
        assert_eq!(switcher.shows_at(opened), Some(opened + SHOW_AFTER));
        assert!(switcher.animating(opened + SHOW_AFTER));
        assert_eq!(switcher.shows_at(opened + SHOW_AFTER), None);
    }
}
