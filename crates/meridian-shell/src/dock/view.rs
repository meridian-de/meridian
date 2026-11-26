//! How the dock is drawn: its plate along the edge of its surface with the
//! icons on it, each where the layout puts it, grown near the pointer,
//! leaping while its app starts; and where the compositor is told the
//! icons of windows are. All of it is worked out as along the bottom edge
//! and turned a quarter onto a side.

use meridian_toolkit::meridian::LayerTold;
use meridian_toolkit::{
    Align, Anchor, DragData, KeyboardInteractivity, Layer, LayerOptions, Paint, Side, Spring,
    Surface, View, Widget, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion,
    canvas::Filter,
    empty, layer, overlay, paint,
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

pub(crate) const PLATE_RADIUS: f32 = 18.5;
const POPOVER_GAP: f32 = 8.0;
const DROP_TARGET_RADIUS: f32 = 16.0;
const PRESSED: Filter = Filter {
    blur: 0.0,
    brightness: 0.7,
    saturation: 1.0,
};

impl Row {
    fn magnifies() -> bool {
        Self::image_size() > Self::icon_size()
    }

    fn moving(&self) -> Option<Spring> {
        if self.zooming.is_some() {
            Some(Spring::QUICK)
        } else if self.zoom && Self::magnifies() && self.menu.is_none() {
            None
        } else {
            Some(Spring::SWIFT)
        }
    }

    pub(super) fn plate_ends(&self, laid: &Laid) -> (f32, f32) {
        let width = self.length();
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
        let exclusive_zone = if self.visibility == Visibility::Always && !self.on_mobile() {
            (height - laid.headroom) as i32 - room::given_to_tiles(ROW_ABOVE as i32)
        } else {
            0
        };
        // Along all of its edge, so that it keeps its size as icons come
        // and go; the plate is laid out in its middle.
        let (anchor, size) = match self.edge() {
            Edge::Left => (Anchor::Left | Anchor::Top | Anchor::Bottom, (size, 0)),
            Edge::Right => (Anchor::Right | Anchor::Top | Anchor::Bottom, (size, 0)),
            Edge::Top | Edge::Bottom => (Anchor::Bottom | Anchor::Left | Anchor::Right, (0, size)),
        };
        let options = LayerOptions {
            // Over the apps' card, on the layer the card is on, and over it;
            // on a Mobile display part of home, under the apps.
            layer: if self.over_apps {
                Layer::Overlay
            } else if self.on_mobile() {
                Layer::Bottom
            } else {
                Layer::Top
            },
            anchor,
            size,
            exclusive_zone,
            // Taking the keyboard would take the focus from the window
            // whose icon is clicked, so the click could not tell that it
            // had it.
            keyboard: KeyboardInteractivity::None,
            namespace: "dock".to_owned(),
            passive: true,
            ..LayerOptions::default()
        };
        let dock = layer("dock", options, self.root(style, &laid, height))
            .on_made(Message::Made)
            .on_output(Message::OnOutput)
            .on_shown(Message::Shown)
            .on_covered(Message::Covered);
        if self.look().plateless() {
            dock.on_behind(Message::Behind)
        } else {
            dock
        }
    }

    pub(super) fn on_surface(&self, height: f32) -> OnSurface {
        OnSurface {
            edge: self.edge(),
            deep: height,
        }
    }

    fn root(&self, style: &Style, laid: &Laid, height: f32) -> View<Message> {
        let look = self.look();
        let on = self.on_surface(height);
        let bottom = height - self.row_below() - PLATE_PADDING;
        let top = bottom - laid.rest_height;
        let moving = self.moving();
        let mut layers: Vec<View<Message>> = self
            .plates(style, look, laid, (top - PLATE_PADDING, on))
            .into_iter()
            .map(|plate| animated(plate, moving))
            .collect();
        for (item, slot) in self.row.iter().zip(&laid.slots) {
            // Islands are parted where lines would be.
            if look == Look::Floating && item.kind == Kind::Line {
                continue;
            }
            layers.push(self.item_view(style, item, slot, (top, bottom, on), moving));
        }
        layers.extend(self.home_field(height, on));
        let (dx, dy) = on.shift((0.0, self.sunk));
        let content: View<Message> = overlay(layers).expand().offset(dx, dy).into();
        let content = match foreground(look) {
            Some(color) => content.foreground(color),
            None if look.plateless() => edge::plateless(content, self.shade),
            None => content,
        };
        let content = if self.following {
            content
        } else {
            content.animate(Spring::SWIFT)
        };
        let (x, y, width, area_height) = self.input_area(laid, height);
        let area = on
            .place(empty(), (x, y), (width, area_height))
            .input_region();
        let length = self.length();
        let apps = self.has_applet("apps");
        overlay![area, content]
            .expand()
            .on_sized(Message::Sized)
            .on_pointer(move |at| Message::Pointer(at.map(|at| on.along(at).min(length))))
            .on_wheel(Message::Wheel)
            .on_drop(move |carry| shuffle::carried(apps, &carry))
            .into()
    }

    fn plates(
        &self,
        style: &Style,
        look: Look,
        laid: &Laid,
        (top, on): (f32, OnSurface),
    ) -> Vec<View<Message>> {
        // A bar reaches the edge, under the room kept below what is on it.
        let bar = matches!(look, Look::Scheme | Look::Solid(_));
        let deep =
            laid.rest_height + 2.0 * PLATE_PADDING + if bar { self.row_below() } else { 0.0 };
        let placed = |plate: View<Message>, left: f32, right: f32| {
            on.place(plate, (left, top), (right - left, deep))
        };
        let (left, right) = self.plate_ends(laid);
        let plate = match look {
            Look::Transparent | Look::AppColor => return Vec::new(),
            Look::Scheme => edge::across(style, on.edge, empty()),
            Look::Solid(color) => edge::solid(empty(), color),
            Look::FloatingBar => empty().radius(PLATE_RADIUS).part(Tier::Bar),
            Look::Attached => {
                // Along the whole edge, it flares only as far as the room
                // left beside it.
                let flare = if self.whole_edge() {
                    left.min(ATTACHED_RADIUS)
                } else {
                    ATTACHED_RADIUS
                };
                let plate = edge::attached(style, on.edge, flare, deep, empty());
                return vec![placed(plate, left - flare, right + flare).key("plate")];
            }
            Look::Floating => {
                return self
                    .island_ends(laid)
                    .into_iter()
                    .enumerate()
                    .map(|(at, (left, right))| {
                        let island = empty().radius(PLATE_RADIUS).part(Tier::Bar);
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
        let width = self.length();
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
        (top, bottom, on): (f32, f32, OnSurface),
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
            let along = item.size(0.0, 1.0).0;
            let line = items::line(bottom - top, on.edge).opacity(opacity);
            let line = on.place(line, (slot.x.round(), top), (along, bottom - top));
            return animated(line, moving).key(&item.key);
        }
        let (image, factor) = (Self::image_size(), Self::factor());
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
            item.framed(factor, on.edge, self.applet_shown(item, image))
        } else {
            let notified = self.shell.notifications.has_dot(&item.key);
            item.content((image, factor), on.edge, notified)
        };
        let (shown_width, shown_height) = on.turned((width, height));
        let mut face = overlay![content].min_size(shown_width, shown_height);
        let (side, (gap_x, gap_y)) = on.popover_side();
        if self.hovered.as_ref() == Some(&item.key) && !item.name.is_empty() && !self.dragging() {
            face = face
                .popover(side, items::name_pill(&item.name))
                .popover_offset(gap_x, gap_y)
                .passive_popover();
        }
        let mut inner: View<Message> = overlay![face]
            .scale(scale)
            .opacity(opacity)
            .pressed_filter(PRESSED)
            .focusable(false)
            .on_press(Message::Pressed(key))
            .on_touch_long_press(Message::Secondary(secondary.clone()))
            .on_secondary_press(move |_, _| Message::Secondary(secondary.clone()))
            .on_middle_press(Message::Middle(middle))
            .on_pointer(move |at| Message::Hovered(hovered.clone(), at.is_some()))
            .into();
        inner = item.named_for_readers(inner);
        if item.kind == Kind::Program {
            inner = inner.on_wheel(programs::wheeled(item.key.clone()));
        }
        if matches!(item.kind, Kind::App | Kind::Minimized) {
            let key = item.key.clone();
            // Not the dock's own icons, nor the app grid's, being moved.
            inner = inner.spring_loaded(move |carried| {
                (!matches!(carried, DragData::Text(Some(_)))).then(|| Message::Rested(key.clone()))
            });
        }
        if self.drop_target.as_ref() == Some(&item.key) {
            inner = inner
                .radius(DROP_TARGET_RADIUS)
                .background(paint::GLASS_CONTROL_PRESSED);
        }
        // Dropped, it snaps straight to its resting size without fading and
        // growing back out of its place.
        if let Some(landing) = self
            .landing
            .as_ref()
            .filter(|landing| landing.key == item.key)
        {
            inner = inner.enter_scaled(1.0, landing.count);
        }
        inner = self.carrying(item, scale, animated(inner, moving));
        if let Some(menu) = self.menu_of(style, item) {
            inner = inner
                .popover(side, menu)
                .popover_offset(gap_x, gap_y)
                .on_popover_dismissed(Message::MenuClosed);
        }
        let leaping = match item.launched {
            Some(launched) => overlay![inner].bounce_toward(
                on.shift((0.0, -Self::bounce_height())),
                BOUNCE.as_secs_f32(),
                launched.leaps.unwrap_or(0),
            ),
            None => overlay![inner],
        };
        let outer = on.place_scaled(
            overlay![leaping].into(),
            (slot.x, y),
            (width, height),
            scale,
        );
        let outer = self.arriving(item, on, outer);
        animated(outer, moving).key(&item.key)
    }

    fn arriving(&self, item: &Item, on: OnSurface, outer: View<Message>) -> View<Message> {
        match &self.landing {
            Some(landing) if landing.key == item.key => {
                let (from_x, from_y) = on.shift(landing.from);
                outer.enter_from(from_x, from_y, landing.count)
            }
            _ => outer,
        }
    }

    pub(super) fn send_rectangles(&mut self, laid: &Laid, bottom: f32) {
        let Some(surface) = self.surface.clone() else {
            return;
        };
        let (image, factor) = (Self::image_size(), Self::factor());
        let on = self.on_surface(self.height(laid));
        let rect = |at: (f32, f32), size: (f32, f32)| {
            let ((x, y), (width, height)) = on.box_of(at, size);
            rect(x, y, width, height)
        };
        let place = |item: &Item, slot: &Slot| {
            let (_, height) = item.size(image, factor);
            let (x, y, width, shown) = item.window_place(image, factor);
            let top = bottom - height * slot.scale + self.sunk;
            rect(
                (slot.x + x * slot.scale, top + y * slot.scale),
                (width * slot.scale, shown * slot.scale),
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
                    (
                        f32::midpoint(left, right) - image / 2.0,
                        middle - image / 2.0,
                    ),
                    (image, image),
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

const ON_BAR: Paint = Paint::styled(|style| {
    Paint::Color(if style.glass {
        style.glass(Tier::Bar).foreground
    } else {
        style.dialog.foreground
    })
});

fn foreground(look: Look) -> Option<Paint> {
    match look {
        Look::Solid(color) => Some(Paint::Color(edge::text_on(color))),
        Look::Scheme | Look::Attached => Some(ON_BAR),
        Look::FloatingBar | Look::Floating | Look::Transparent | Look::AppColor => None,
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct OnSurface {
    pub edge: Edge,
    pub deep: f32,
}

impl OnSurface {
    fn side(self) -> bool {
        matches!(self.edge, Edge::Left | Edge::Right)
    }

    pub(super) fn box_of(
        self,
        (x, y): (f32, f32),
        (width, height): (f32, f32),
    ) -> ((f32, f32), (f32, f32)) {
        match self.edge {
            Edge::Left => ((self.deep - y - height, x), (height, width)),
            Edge::Right => ((y, x), (height, width)),
            Edge::Top | Edge::Bottom => ((x, y), (width, height)),
        }
    }

    fn turned(self, (width, height): (f32, f32)) -> (f32, f32) {
        if self.side() {
            (height, width)
        } else {
            (width, height)
        }
    }

    fn shift(self, (along, toward): (f32, f32)) -> (f32, f32) {
        match self.edge {
            Edge::Left => (-toward, along),
            Edge::Right => (toward, along),
            Edge::Top | Edge::Bottom => (along, toward),
        }
    }

    fn popover_side(self) -> (Side, (f32, f32)) {
        match self.edge {
            Edge::Left => (Side::Right, (POPOVER_GAP, 0.0)),
            Edge::Right => (Side::Left, (-POPOVER_GAP, 0.0)),
            Edge::Top | Edge::Bottom => (Side::Top, (0.0, -POPOVER_GAP)),
        }
    }

    fn place_scaled<M>(
        self,
        view: View<M>,
        at: (f32, f32),
        size: (f32, f32),
        scale: f32,
    ) -> View<M> {
        let ((x, y), _) = self.box_of(at, (size.0 * scale, size.1 * scale));
        let (width, height) = self.turned(size);
        view.align(Align::Start, Align::Start).offset(
            x - width * (1.0 - scale) / 2.0,
            y - height * (1.0 - scale) / 2.0,
        )
    }

    fn along(self, (x, y): (f32, f32)) -> f32 {
        if self.side() { y } else { x }
    }

    pub(super) fn place<M>(self, view: View<M>, at: (f32, f32), size: (f32, f32)) -> View<M> {
        let ((x, y), (width, height)) = self.box_of(at, size);
        view.min_size(width, height)
            .align(Align::Start, Align::Start)
            .offset(x, y)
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
