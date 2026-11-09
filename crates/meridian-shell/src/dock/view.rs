//! How the dock is drawn: its plate along the bottom of its surface with
//! the icons on it, each where the layout puts it, grown near the pointer,
//! leaping while its app starts; and where the compositor is told the
//! icons of windows are.

use meridian_toolkit::{
    Align, Anchor, Carried, KeyboardInteractivity, Layer, LayerOptions, Paint, Side, Spring,
    Surface, View,
    canvas::{Color, Filter},
    empty, layer, overlay,
    style::{Style, Tier},
};

use super::{
    BOUNCE, Message, ROW_ABOVE, Row,
    hiding::Visibility,
    items::{self, Item, Kind},
    layout::{self, Laid, PLATE_PADDING, Slot},
    programs, shuffle,
};
use crate::{
    edge::{self, ATTACHED_RADIUS, Edge, Look},
    room,
    wayland::Rect,
};

const PLATE_RADIUS: f32 = 24.0;
const POPOVER_GAP: f32 = 8.0;
const DROP_TARGET_RADIUS: f32 = 16.0;
const PRESSED: Filter = Filter {
    blur: 0.0,
    brightness: 0.7,
    saturation: 1.0,
};

impl Row {
    fn magnifies(&self) -> bool {
        self.image_size() > self.icon_size()
    }

    fn moving(&self) -> Option<Spring> {
        if self.zooming.is_some() {
            Some(Spring::QUICK)
        } else if self.zoom && self.magnifies() && self.menu.is_none() {
            None
        } else {
            Some(Spring::SWIFT)
        }
    }

    pub(super) fn plate_ends(&self, laid: &Laid) -> (f32, f32) {
        let width = self.display_width();
        if self.whole_edge() {
            return self.whole_ends();
        }
        let least = laid.rest_width.ceil() + 2.0 * PLATE_PADDING;
        let (left, right) = if let (Some(first), Some(last), Some(piece)) = (
            laid.slots.first(),
            laid.slots.last(),
            self.pieces().last().copied(),
        ) {
            (
                (first.x - first.gap).floor() - PLATE_PADDING,
                (last.x + piece.width * last.scale + laid.trailing_gap).ceil() + PLATE_PADDING,
            )
        } else {
            let left = ((width - laid.rest_width) / 2.0).floor() - PLATE_PADDING;
            (left, left + laid.rest_width.floor() + 2.0 * PLATE_PADDING)
        };
        if right - left < least {
            let left = ((width - least) / 2.0).floor();
            (left, left + least)
        } else {
            (left, right)
        }
    }

    pub(super) fn surface_view(&self, style: &Style) -> Surface<Message> {
        let laid = self.laid();
        let height = self.height(&laid);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the height of a bar"
        )]
        let size = height.ceil() as u32;
        #[expect(clippy::cast_possible_truncation, reason = "the height of a bar")]
        let exclusive_zone = if self.visibility == Visibility::Always {
            (height - laid.headroom) as i32 - room::given_to_tiles(ROW_ABOVE as i32)
        } else {
            0
        };
        let options = LayerOptions {
            // Over the app grid, on the layer the grid is on, and over it.
            layer: if self.over_app_grid {
                Layer::Overlay
            } else {
                Layer::Top
            },
            // Along all of the bottom edge, so that it keeps its size as
            // icons come and go; the plate is laid out in its middle.
            anchor: Anchor::Bottom | Anchor::Left | Anchor::Right,
            size: (0, size),
            exclusive_zone,
            // Taking the keyboard would take the focus from the window
            // whose icon is clicked, so the click could not tell that it
            // had it.
            keyboard: KeyboardInteractivity::None,
            namespace: "dock".to_owned(),
            passive: true,
            ..LayerOptions::default()
        };
        layer("dock", options, self.root(style, &laid, height))
            .on_made(Message::Made)
            .on_output(Message::OnOutput)
            .on_shown(Message::Shown)
            .on_covered(Message::Covered)
    }

    fn root(&self, style: &Style, laid: &Laid, height: f32) -> View<Message> {
        let look = self.look();
        let bottom = height - self.row_below() - PLATE_PADDING;
        let top = bottom - laid.rest_height;
        let moving = self.moving();
        let mut layers: Vec<View<Message>> = self
            .plates(style, look, laid, top - PLATE_PADDING)
            .into_iter()
            .map(|plate| animated(plate, moving))
            .collect();
        for (item, slot) in self.row.iter().zip(&laid.slots) {
            // Islands are parted where lines would be.
            if look == Look::Floating && item.kind == Kind::Line {
                continue;
            }
            layers.push(self.item_view(style, item, slot, (top, bottom), moving));
        }
        let content = overlay(layers).expand(true, true).offset(0.0, self.sunk);
        let content = match foreground(style, look) {
            Some(color) => content.foreground(color),
            None => content,
        };
        let content = if self.following {
            content
        } else {
            content.animate(Spring::SWIFT)
        };
        let (x, y, width, area_height) = self.input_area(laid, height);
        let area = empty()
            .least(width, area_height)
            .align(Align::Start, Align::Start)
            .offset(x, y)
            .solid();
        let display_width = self.display_width();
        let apps = self.has_applet("apps");
        overlay([area, content])
            .expand(true, true)
            .on_pointer(move |at| Message::Pointer(at.map(|(x, _)| x.min(display_width))))
            .on_wheel(Message::Wheel)
            .on_carried(move |carry| shuffle::carried(apps, &carry))
    }

    fn plates(&self, style: &Style, look: Look, laid: &Laid, top: f32) -> Vec<View<Message>> {
        let deep = laid.rest_height + 2.0 * PLATE_PADDING;
        let placed = |plate: View<Message>, left: f32, right: f32| {
            plate
                .least(right - left, deep)
                .align(Align::Start, Align::Start)
                .offset(left, top)
        };
        let (left, right) = self.plate_ends(laid);
        let plate = match look {
            Look::Scheme => edge::across(style, Edge::Bottom, empty()),
            Look::Solid(color) => edge::solid(empty(), color),
            Look::FloatingBar => empty().radius(PLATE_RADIUS).part(style, Tier::Bar),
            Look::Attached => {
                // Along the whole edge, it flares only as far as the room
                // left beside it.
                let flare = if self.whole_edge() {
                    left.min(ATTACHED_RADIUS)
                } else {
                    ATTACHED_RADIUS
                };
                let plate = edge::attached(style, Edge::Bottom, flare, deep, empty());
                return vec![placed(plate, left - flare, right + flare).key("plate")];
            }
            Look::Floating => {
                return self
                    .island_ends(laid)
                    .into_iter()
                    .enumerate()
                    .map(|(at, (left, right))| {
                        let island = empty().radius(PLATE_RADIUS).part(style, Tier::Bar);
                        placed(island, left, right).key(("plate", at))
                    })
                    .collect();
            }
        };
        vec![placed(plate, left, right).key("plate")]
    }

    fn island_ends(&self, laid: &Laid) -> Vec<(f32, f32)> {
        let mut ends = Vec::new();
        let mut run: Option<(f32, f32)> = None;
        let mut lane = None;
        for ((item, slot), piece) in self.row.iter().zip(&laid.slots).zip(self.pieces()) {
            if lane.replace(item.lane) != Some(item.lane) {
                ends.extend(run.take());
            }
            if matches!(item.kind, Kind::Line | Kind::Space) {
                ends.extend(run.take());
                continue;
            }
            let left = (slot.x - slot.gap).floor() - PLATE_PADDING;
            let right = (slot.x + piece.width * slot.scale).ceil() + PLATE_PADDING;
            run = Some(run.map_or((left, right), |(left, _)| (left, right)));
        }
        if let Some((left, right)) = run {
            ends.push((left, right + laid.trailing_gap.ceil()));
        }
        if ends.is_empty() {
            ends.push(self.plate_ends(laid));
        }
        ends
    }

    /// Where the dock takes the pointer: as wide as the plate gets while
    /// icons grow under it, otherwise the plate down to the bottom edge, of
    /// which a hidden dock leaves the bottom row of the display for the
    /// pointer to find.
    fn input_area(&self, laid: &Laid, height: f32) -> (f32, f32, f32, f32) {
        let width = self.display_width();
        if self.pointer_inside || self.dragging() {
            if self.whole_edge() {
                let (left, right) = self.plate_ends(laid);
                return (left, 0.0, right - left, height);
            }
            let span = layout::wanted_width(&self.pieces(), &self.sizing()).min(width);
            return ((width - span) / 2.0, 0.0, span, height);
        }
        let (left, right) = self.plate_ends(laid);
        let plate_top = height - self.row_below() - laid.rest_height - 2.0 * PLATE_PADDING;
        let top = (plate_top + self.sunk)
            .floor()
            .clamp(0.0, (height - 1.0).max(0.0));
        (left, top, right - left, height - top)
    }

    fn item_view(
        &self,
        style: &Style,
        item: &Item,
        slot: &Slot,
        (top, bottom): (f32, f32),
        moving: Option<Spring>,
    ) -> View<Message> {
        // Taken up by a drag, its place is left empty.
        let carried = self
            .taken
            .as_ref()
            .is_some_and(|taken| taken.key == item.key);
        let opacity = if item.coming || item.leaving || carried {
            0.0
        } else {
            1.0
        };
        if item.kind == Kind::Space {
            return empty().key(&item.key);
        }
        if item.kind == Kind::Line {
            let line = items::line(bottom - top)
                .opacity(opacity)
                .align(Align::Start, Align::Start)
                .offset(slot.x.round(), top);
            return animated(line, moving).key(&item.key);
        }
        let (image, factor) = (self.image_size(), self.factor());
        let (width, height) = item.size(image, factor);
        let scale = slot.scale;
        let y = bottom - height * scale;
        let (key, secondary, middle, hovered) = (
            item.key.clone(),
            item.key.clone(),
            item.key.clone(),
            item.key.clone(),
        );
        // The name and the menu are on popups of their own, the one fading
        // as the other comes.
        let content = if item.kind == Kind::Applet {
            item.framed(style, factor, self.applet_shown(style, item, image))
        } else {
            item.content(style, image, factor)
        };
        let mut face = overlay([content]).least(width, height);
        if self.hovered.as_ref() == Some(&item.key) && !item.name.is_empty() && !self.dragging() {
            face = face
                .popover(Side::Top, items::name_pill(style, &item.name))
                .popover_offset(0.0, -POPOVER_GAP)
                .passive_popover();
        }
        let mut inner = overlay([face])
            .scale(scale)
            .opacity(opacity)
            .pressed_filter(PRESSED)
            .focusable(false)
            .on_press(Message::Pressed(key))
            .on_finger_held(Message::Secondary(secondary.clone()))
            .on_secondary_press(move |_, _| Message::Secondary(secondary.clone()))
            .on_middle_press(Message::Middle(middle))
            .on_pointer(move |at| Message::Hovered(hovered.clone(), at.is_some()));
        inner = item.named_for_readers(inner);
        if item.kind == Kind::Program {
            inner = inner.on_wheel(programs::wheeled(item.key.clone()));
        }
        if matches!(item.kind, Kind::App | Kind::Minimized) {
            let key = item.key.clone();
            // Not the dock's own icons, nor the app grid's, being moved.
            inner = inner.spring_loaded(move |carried| {
                (!matches!(carried, Carried::Text(Some(_)))).then(|| Message::Rested(key.clone()))
            });
        }
        if self.drop_target.as_ref() == Some(&item.key) {
            inner = inner
                .radius(DROP_TARGET_RADIUS)
                .fill(Paint::Current(style.controls(style.glass).pressed));
        }
        // Dropped, it snaps straight to its resting size without fading and
        // growing back out of its place.
        if let Some(landing) = self
            .landing
            .as_ref()
            .filter(|landing| landing.key == item.key)
        {
            inner = inner.arrives_scaled(1.0, landing.count);
        }
        inner = self.carrying(style, item, scale, animated(inner, moving));
        if let Some(menu) = self.menu_of(style, item) {
            inner = inner
                .popover(Side::Top, menu)
                .popover_offset(0.0, -POPOVER_GAP)
                .on_popover_dismissed(Message::MenuClosed);
        }
        let leaping = match item.launched {
            Some(launched) => overlay([inner]).leaping(
                self.bounce_height(),
                BOUNCE.as_secs_f32(),
                launched.leaps.unwrap_or(0),
            ),
            None => overlay([inner]),
        };
        let outer = overlay([leaping]).align(Align::Start, Align::Start).offset(
            slot.x - width * (1.0 - scale) / 2.0,
            y - height * (1.0 - scale) / 2.0,
        );
        let outer = match &self.landing {
            Some(landing) if landing.key == item.key => {
                outer.arrives_from(landing.from.0, landing.from.1, landing.count)
            }
            _ => outer,
        };
        animated(outer, moving).key(&item.key)
    }

    pub(super) fn send_rectangles(&mut self, laid: &Laid, bottom: f32) {
        let Some(surface) = self.surface.clone() else {
            return;
        };
        let (image, factor) = (self.image_size(), self.factor());
        let place = |item: &Item, slot: &Slot| {
            let (_, height) = item.size(image, factor);
            let (x, y, width, shown) = item.window_place(image, factor);
            let top = bottom - height * slot.scale + self.sunk;
            rect(
                slot.x + x * slot.scale,
                top + y * slot.scale,
                width * slot.scale,
                shown * slot.scale,
            )
        };
        let own_places: Vec<u32> = self
            .row
            .iter()
            .filter(|item| item.kind == Kind::Minimized && !item.leaving)
            .filter_map(|item| item.windows.first().copied())
            .collect();
        let mut wanted: Vec<(u32, Rect)> = Vec::new();
        for (item, slot) in self.row.iter().zip(&laid.slots) {
            if !matches!(item.kind, Kind::App | Kind::Minimized) || item.leaving {
                continue;
            }
            let rect = place(item, slot);
            for id in &item.windows {
                // A minimized window goes to its own place, not to its
                // app's.
                if item.kind == Kind::App && own_places.contains(id) {
                    continue;
                }
                wanted.push((*id, rect));
            }
        }
        // Without the apps, the others go where a picture of them would, or
        // toward the middle of the dock.
        if !self.has_applet("apps") {
            let last_picture = self
                .row
                .iter()
                .zip(&laid.slots)
                .rfind(|(item, _)| item.kind == Kind::Minimized && !item.leaving)
                .map(|(item, slot)| place(item, slot));
            let rect = last_picture.unwrap_or_else(|| {
                let (left, right) = self.plate_ends(laid);
                let middle = bottom - laid.rest_height / 2.0 + self.sunk;
                rect(
                    f32::midpoint(left, right) - image / 2.0,
                    middle - image / 2.0,
                    image,
                    image,
                )
            });
            for window in self.shell.wayland.windows() {
                if !wanted.iter().any(|(id, _)| *id == window.id) {
                    wanted.push((window.id, rect));
                }
            }
        }
        for &(id, rect) in &wanted {
            if self.sent.get(&id) != Some(&rect) {
                self.shell.wayland.set_rectangle(id, &surface, rect);
                self.sent.insert(id, rect);
            }
        }
        // Those it does not show go nowhere of its own.
        let wayland = &self.shell.wayland;
        self.sent.retain(|&id, _| {
            let kept = wanted.iter().any(|(shown, _)| *shown == id);
            if !kept {
                wayland.set_rectangle(id, &surface, Rect::default());
            }
            kept
        });
    }
}

fn foreground(style: &Style, look: Look) -> Option<Color> {
    match look {
        Look::Solid(color) => Some(edge::text_on(color)),
        Look::Scheme | Look::Attached if style.glass => Some(style.glass(Tier::Bar).foreground),
        Look::Scheme | Look::Attached => Some(style.dialog.foreground),
        Look::FloatingBar | Look::Floating => None,
    }
}

fn animated<M>(view: View<M>, spring: Option<Spring>) -> View<M> {
    match spring {
        Some(spring) => view.animate(spring),
        None => view,
    }
}

#[expect(clippy::cast_possible_truncation, reason = "places on a surface")]
fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x: x.round() as i32,
        y: y.round() as i32,
        width: width.round() as i32,
        height: height.round() as i32,
    }
}
