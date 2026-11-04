//! Laying the controls out, while the layout's schema is installed: the
//! edit button turns it on and off. A control clicked meanwhile, or its
//! corner's badge, gives it its next size; one dragged goes where the pointer
//! takes it as the others move out of its way, held at the card's side turns
//! the page, and its other badge takes it off. Under the controls,
//! Add Controls opens a page of those left out, and Reset, which a first
//! click arms for a while, turning it red, puts the default layout back
//! with a second. The two come in split from a seam between them, and go
//! back into it.

use std::{collections::HashMap, time::Duration};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Drag, DragPhase, Paint, Placed, Sides, Spring, Timer, View, empty, label, overlay, row,
    style::Style, symbol,
};

use super::{
    CARD_PADDING, Event, Page,
    controls::Control,
    parts::{SYMBOL, choice, page, top_button},
};
use crate::{
    bar::{Bars, Message},
    control_center::layout::{self, Size},
};

pub(super) const MOVE: Spring = Spring::QUICK;
/// The badge taking a control off: how wide, and how small before it
/// comes in.
const BADGE: f32 = 20.0;
const BADGE_AWAY: f32 = 0.5;
const BADGE_FADE: Spring = Spring::QUICK;
const PILL: f32 = 26.0;
const PILL_SIDES: f32 = 12.0;
const PILL_FONT: &str = "Adwaita Sans Medium 10.83";
const PILLS_SPACING: f32 = 7.0;
const PILLS_ABOVE: f32 = 10.0;
/// How small each is at the seam, before they split.
const JOINED: f32 = 0.6;
/// How long Reset waits for its second click, and what its red fades in
/// and out on.
const ARMED: Duration = Duration::from_secs(3);
const ARMING: Spring = Spring::QUICK;
/// How near the card's side the pointer turns the page with a tile held
/// there, and how long it is held there before each.
const SIDE: f32 = 32.0;
const SIDE_WAIT: Duration = meridian_motion::SPRING_LOADING;

#[derive(Default)]
pub(super) struct Editing {
    pub(super) on: bool,
    moving: Option<Moving>,
    pub(super) armed: Option<Timer>,
    frames: HashMap<String, Placed>,
    pub(super) grid: Option<Placed>,
    pub(super) add: Option<Placed>,
    pub(super) reset: Option<Placed>,
}

impl Editing {
    pub(super) fn end(&mut self) {
        self.on = false;
        self.moving = None;
        self.armed = None;
    }

    pub(super) fn placed(&mut self, id: String, placed: Placed) {
        self.frames.insert(id, placed);
    }
}

struct Moving {
    id: String,
    from: Placed,
    by: (f32, f32),
    at: (f32, f32),
    layout: Vec<(String, Size)>,
    turning: Option<(bool, Timer)>,
    gliding: bool,
}

impl Bars {
    pub(super) fn edit_button(&self, style: &Style) -> Option<View<Message>> {
        self.center.settings.layout.as_ref()?;
        let (name, tooltip) = if self.center.editing.on {
            ("object-select-symbolic", gettext("Done"))
        } else {
            ("document-edit-symbolic", gettext("Edit Controls"))
        };
        Some(top_button(
            style,
            self.center.top_row_backed(),
            name,
            tooltip,
            Message::Center(Event::Edit),
        ))
    }

    pub(super) fn layout_shown(&self) -> Vec<(String, Size)> {
        self.center
            .editing
            .moving
            .as_ref()
            .map_or_else(|| self.center.layout(), |moving| moving.layout.clone())
    }

    pub(super) fn laid_out(
        &self,
        style: &Style,
        control: &Control,
        view: View<Message>,
        page: u32,
    ) -> View<Message> {
        let center = &self.center;
        let id = control.id.as_ref();
        let mut layers = vec![view.animate(MOVE)];
        if center.editing.on {
            let dragged = id.to_owned();
            layers.push(
                empty()
                    .on_press(Message::Center(Event::Step(id.to_owned())))
                    .on_drag(move |drag| Message::Center(Event::Dragged(dragged.clone(), drag))),
            );
        }
        layers.extend(self.badges(style, control));
        let moving = center
            .editing
            .moving
            .as_ref()
            .filter(|moving| moving.id == id);
        // In a view of its own, for it to show at once as it is let go of,
        // whatever the rest glides on.
        let face = overlay(layers).opacity(if moving.is_some() { 0.0 } else { 1.0 });
        let placed_id = id.to_owned();
        let laid_out = overlay([face]).on_placed(move |placed| {
            Message::Center(Event::ControlPlaced(placed_id.clone(), placed))
        });
        match moving {
            Some(moving) => {
                #[expect(clippy::cast_precision_loss, reason = "a few pages")]
                let pages_on = self.page_of_tiles(&moving.layout) as f32 - page as f32;
                laid_out.drawn_at(moving.at.0 + pages_on * self.tile_pitch(), moving.at.1)
            }
            None => laid_out.animate(MOVE),
        }
    }

    fn badges(&self, style: &Style, control: &Control) -> Vec<View<Message>> {
        let center = &self.center;
        let id = control.id.as_ref();
        let mut badges = Vec::new();
        if center.settings.layout.is_some() {
            badges.push(badge(style, id, center.editing.on).key("badge"));
            if control.sizes.len() > 1 {
                badges.push(size_badge(style, id, center.editing.on).key("size badge"));
            }
        }
        badges
    }

    pub(super) fn carried_tile(&self, style: &Style) -> Option<View<Message>> {
        let moving = self.center.editing.moving.as_ref()?;
        let shown = self.shown_in(&moving.layout);
        let &(control, size) = shown.iter().find(|(control, _)| control.id == moving.id)?;
        let mut layers = vec![self.control_view(style, control, size)];
        layers.extend(self.badges(style, control));
        let carried = overlay(layers)
            .least(moving.from.width, moving.from.height)
            .most_across(moving.from.width)
            .most_down(moving.from.height)
            .align(Align::Start, Align::Start)
            .drawn_at(moving.at.0 + CARD_PADDING.left, moving.at.1)
            .inert()
            .key("carried");
        Some(if moving.gliding {
            carried.animate(MOVE)
        } else {
            carried
        })
    }

    fn page_of_tiles(&self, layout: &[(String, Size)]) -> usize {
        let last = self.pages_of_tiles(layout).saturating_sub(1);
        self.center.tile_page.min(last as usize)
    }

    fn pages_of_tiles(&self, layout: &[(String, Size)]) -> u32 {
        layout::page_count(&self.placed_in(layout))
    }

    fn placed_in(&self, layout: &[(String, Size)]) -> Vec<layout::Cell> {
        let sizes: Vec<Size> = self
            .shown_in(layout)
            .iter()
            .map(|&(_, size)| size)
            .collect();
        layout::pack(&sizes, self.center.rows())
    }

    pub(super) fn edit_pills(&self, style: &Style) -> Option<View<Message>> {
        let center = &self.center;
        center.settings.layout.as_ref()?;
        let editing = center.editing.on;
        // Apart slower than the room opens, for most of the way to show
        // in it, and together quicker than it closes, for the same.
        let split = if editing {
            Spring::SMOOTH
        } else {
            Spring::QUICK
        };
        let armed = center.editing.armed.is_some();
        let words = |text: String| {
            label(text).font(PILL_FONT).margin(Sides {
                top: 0.0,
                right: PILL_SIDES,
                bottom: 0.0,
                left: PILL_SIDES,
            })
        };
        let filled = |pill: View<Message>| {
            pill.least(0.0, PILL)
                .radius(PILL / 2.0)
                .sinks()
                .sensitive(editing)
                .animate(ARMING)
        };
        let add = filled(overlay([words(gettext("Add Controls"))]))
            .control(style, true)
            .on_press(Message::Center(Event::Open(Page::Gallery)))
            .on_placed(|placed| Message::Center(Event::AddPlaced(placed)));
        let reset = filled(overlay([words(gettext("Reset")).animate(ARMING)]));
        let reset = if armed {
            reset.destructive(style, true)
        } else {
            reset.control(style, true)
        }
        .on_press(Message::Center(Event::Reset))
        .on_placed(|placed| Message::Center(Event::ResetPlaced(placed)));
        let widths = (
            center.editing.add.map_or(0.0, |add| add.width),
            center.editing.reset.map_or(0.0, |reset| reset.width),
        );
        // Each shrunk about its edge at the seam and moved up to it, so
        // that they grow apart from it without covering each other.
        let posed = |pill: View<Message>, width: f32, inner: f32, toward: f32| {
            let pill = if editing {
                pill
            } else {
                pill.scale(JOINED)
                    .offset(width * (1.0 - JOINED) * (inner - 0.5) + toward, 0.0)
                    .opacity(0.0)
            };
            overlay([pill.animate(split)])
        };
        let pills = row([
            posed(add, widths.0, 1.0, PILLS_SPACING / 2.0),
            posed(reset, widths.1, 0.0, -PILLS_SPACING / 2.0),
        ])
        .spacing(PILLS_SPACING)
        .align(Align::Center, Align::Start)
        .margin(Sides {
            top: PILLS_ABOVE,
            ..Sides::default()
        });
        let pills = overlay([pills]);
        Some(if editing { pills } else { pills.cut_down(0.0) })
    }

    pub(super) fn gallery_page(&self, style: &Style) -> View<Message> {
        let layout = self.center.layout();
        let left_out = self
            .controls()
            .filter(|control| {
                self.control_view_shows(&control.id)
                    && !layout.iter().any(|(id, _)| *id == control.id)
            })
            .map(|control| {
                choice(
                    style,
                    Some(&control.icon),
                    &control.title(),
                    false,
                    Message::Center(Event::PutBack(control.id.clone().into_owned())),
                )
            })
            .collect();
        page(
            style,
            &gettext("Add Controls"),
            None,
            Message::Center(Event::Back),
            left_out,
        )
    }

    pub(super) fn edit(&mut self) {
        let center = &mut self.center;
        center.editing.on = !center.editing.on;
        if !center.editing.on {
            center.editing.moving = None;
            center.editing.armed = None;
        }
    }

    pub(super) fn step(&self, id: &str) {
        let Some(control) = self.control(id) else {
            return;
        };
        let mut layout = self.center.layout();
        if let Some((_, size)) = layout.iter_mut().find(|(kept, _)| kept == id) {
            let at = control
                .sizes
                .iter()
                .position(|kept| kept == size)
                .unwrap_or(0);
            *size = control.sizes[(at + 1) % control.sizes.len()];
        }
        self.center.keep(&layout);
    }

    pub(super) fn dragged(&mut self, id: &str, drag: Drag) {
        match drag.phase {
            DragPhase::Began | DragPhase::Moved => {
                let center = &mut self.center;
                if center.editing.moving.is_none() {
                    let (Some(&frame), Some(grid)) =
                        (center.editing.frames.get(id), center.editing.grid)
                    else {
                        return;
                    };
                    // Both as far back as the pages are turned.
                    let from = Placed {
                        x: frame.x - grid.x,
                        y: frame.y - grid.y,
                        ..frame
                    };
                    center.editing.moving = Some(Moving {
                        id: id.to_owned(),
                        from,
                        by: (0.0, 0.0),
                        at: (from.x, from.y),
                        layout: center.layout(),
                        turning: None,
                        gliding: false,
                    });
                }
                if let Some(moving) = center.editing.moving.as_mut() {
                    moving.gliding = false;
                }
                self.drag_to(id, drag.dx, drag.dy);
                self.turn_at_side(drag.x);
            }
            DragPhase::Ended | DragPhase::Refused => {
                if let Some(moving) = self.center.editing.moving.take() {
                    self.center.keep(&moving.layout);
                }
            }
        }
    }

    fn turn_at_side(&mut self, x: f32) {
        let Some(card) = self.center.card_placed else {
            return;
        };
        let way = if x < card.x + SIDE {
            Some(false)
        } else if x > card.x + card.width - SIDE {
            Some(true)
        } else {
            None
        };
        let sender = self.sender.clone();
        if let Some(moving) = self.center.editing.moving.as_mut()
            && moving.turning.as_ref().map(|(way, _)| *way) != way
        {
            moving.turning = way.map(|way| {
                (
                    way,
                    sender.every(SIDE_WAIT, Message::Center(Event::EdgeTurn)),
                )
            });
        }
    }

    pub(super) fn edge_turn(&mut self) {
        let Some(moving) = self.center.editing.moving.as_ref() else {
            return;
        };
        let Some((forward, _)) = moving.turning else {
            return;
        };
        let (id, by, page) = (
            moving.id.clone(),
            moving.by,
            self.page_of_tiles(&moving.layout),
        );
        let last = self.pages_of_tiles(&moving.layout).saturating_sub(1) as usize;
        let next = if forward {
            (page + 1).min(last)
        } else {
            page.saturating_sub(1)
        };
        if next != page {
            self.center.tile_page = next;
            if let Some(moving) = self.center.editing.moving.as_mut() {
                moving.gliding = true;
            }
            self.drag_to(&id, by.0, by.1);
        }
    }

    fn drag_to(&mut self, id: &str, dx: f32, dy: f32) {
        let Some(moving) = self.center.editing.moving.as_ref() else {
            return;
        };
        let page = self.page_of_tiles(&moving.layout);
        let last = self.pages_of_tiles(&moving.layout).saturating_sub(1) as usize;
        let center = &mut self.center;
        let (Some(moving), Some(grid)) = (center.editing.moving.as_mut(), center.editing.grid)
        else {
            return;
        };
        if moving.id != id {
            return;
        }
        let from = moving.from;
        let inside = (grid.width - from.width).max(0.0);
        let left_end = if page > 0 {
            -CARD_PADDING.left - from.width / 2.0
        } else {
            0.0
        };
        let right_end = if page < last {
            grid.width + CARD_PADDING.right - from.width / 2.0
        } else {
            inside
        };
        let at = (
            (from.x + dx).clamp(left_end, right_end.max(left_end)),
            (from.y + dy).clamp(0.0, (grid.height - from.height).max(0.0)),
        );
        moving.by = (dx, dy);
        moving.at = at;
        // Aimed within the page shown, for a control past its edge not to
        // take a place on the next until that is turned to.
        let middle = (
            at.0.clamp(0.0, inside) + from.width / 2.0,
            at.1 + from.height / 2.0,
        );
        self.move_nearest(id, middle, grid.width);
    }

    fn move_nearest(&mut self, id: &str, middle: (f32, f32), width: f32) {
        let Some(moving) = self.center.editing.moving.as_ref() else {
            return;
        };
        let page = u32::try_from(self.page_of_tiles(&moving.layout)).unwrap_or(0);
        let shown = self.shown_in(&moving.layout);
        let Some(from) = shown.iter().position(|(control, _)| control.id == id) else {
            return;
        };
        let sizes: Vec<Size> = shown.iter().map(|&(_, size)| size).collect();
        let heights: Vec<f64> = shown
            .iter()
            .map(|(control, _)| {
                self.center
                    .editing
                    .frames
                    .get(control.id.as_ref())
                    .map_or(0.0, |frame| f64::from(frame.height))
            })
            .collect();
        let to = layout::nearest_place(
            &sizes,
            &heights,
            from,
            (page, (f64::from(middle.0), f64::from(middle.1))),
            layout::Paged {
                width: f64::from(width),
                rows: self.center.rows(),
                pitch: f64::from(self.tile_pitch()),
            },
        );
        if to == from {
            return;
        }
        let others: Vec<String> = shown
            .iter()
            .map(|(control, _)| control.id.as_ref())
            .filter(|other| *other != id)
            .map(str::to_owned)
            .collect();
        let Some(moving) = self.center.editing.moving.as_mut() else {
            return;
        };
        let layout = &mut moving.layout;
        let Some(at) = layout.iter().position(|(kept, _)| kept == id) else {
            return;
        };
        let dragged = layout.remove(at);
        // Before the one shown that it takes the place of, or after the last.
        let before = others.get(to).map_or_else(
            || {
                others
                    .last()
                    .and_then(|last| layout.iter().position(|(kept, _)| kept == last))
                    .map_or(layout.len(), |last| last + 1)
            },
            |next| {
                layout
                    .iter()
                    .position(|(kept, _)| kept == next)
                    .unwrap_or(layout.len())
            },
        );
        layout.insert(before, dragged);
    }

    pub(super) fn take_off(&self, id: &str) {
        let mut layout = self.center.layout();
        layout.retain(|(kept, _)| kept != id);
        self.center.keep(&layout);
    }

    pub(super) fn put_back(&mut self, id: &str) {
        if let Some(control) = self.control(id) {
            let mut layout = self.center.layout();
            layout.push((id.to_owned(), control.sizes[0]));
            self.center.keep(&layout);
            if let Some(cell) = self
                .shown_in(&layout)
                .iter()
                .position(|(shown, _)| shown.id == id)
                .and_then(|at| self.placed_in(&layout).get(at).copied())
            {
                self.center.tile_page = cell.page as usize;
            }
        }
        self.turn_to(Page::Card);
    }

    pub(super) fn reset_pressed(&mut self) {
        let center = &mut self.center;
        if center.editing.armed.take().is_some() {
            if let Some(settings) = &center.settings.layout {
                settings.reset("layout");
            }
            return;
        }
        center.editing.armed = Some(self.sender.after(ARMED, Message::Center(Event::Disarm)));
    }

    pub(super) fn pressed_at(&mut self, x: f32, y: f32) {
        let center = &mut self.center;
        let on_reset = center.editing.reset.is_some_and(|reset| {
            x >= reset.x && x < reset.x + reset.width && y >= reset.y && y < reset.y + reset.height
        });
        if !on_reset {
            center.editing.armed = None;
        }
    }
}

impl super::Center {
    pub(super) fn keep(&self, layout: &[(String, Size)]) {
        if let Some(settings) = &self.settings.layout
            && let Err(error) = settings.set("layout", layout::written(layout))
        {
            tracing::warn!("cannot keep the Control Center's layout: {error}");
        }
    }
}

fn badge(style: &Style, id: &str, shown: bool) -> View<Message> {
    badged(
        style,
        "list-remove-symbolic",
        gettext("Remove"),
        Event::TakeOff(id.to_owned()),
        shown,
    )
    .align(Align::Start, Align::Start)
}

fn size_badge(style: &Style, id: &str, shown: bool) -> View<Message> {
    badged(
        style,
        "view-fullscreen-symbolic",
        gettext("Change Size"),
        Event::Step(id.to_owned()),
        shown,
    )
    .align(Align::End, Align::End)
}

fn badged(
    style: &Style,
    name: &str,
    tooltip: String,
    pressed: Event,
    shown: bool,
) -> View<Message> {
    let badge = overlay([symbol(name, SYMBOL).align(Align::Center, Align::Center)])
        .least(BADGE, BADGE)
        .radius(BADGE / 2.0)
        .fill(Paint::Current(style.controls(style.glass).hover))
        .inset(style)
        .tooltip(tooltip)
        .on_press(Message::Center(pressed))
        .sensitive(shown);
    let badge = if shown {
        badge
    } else {
        badge.opacity(0.0).scale(BADGE_AWAY)
    };
    badge.animate(BADGE_FADE)
}
