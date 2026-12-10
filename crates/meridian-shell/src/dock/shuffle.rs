//! Apps dragged along the dock: an icon taken up gives up its place, the
//! others move apart where it would drop, and let go it goes from the
//! pointer into its place. Dragged off the dock, a pinned app is unpinned,
//! which the drag's icon says. Files dropped on an app open with it, in the
//! Trash go there, and folders and installed apps' entries join the dock.

use meridian_locale::tr;
use std::path::Path;

use meridian_toolkit::{
    Align, DragData, DragPhase, DragPreview, DropData, DropEvent, DropPhase, Spring, View,
    WidgetInput, WidgetLayout, WidgetLook, WidgetMotion, overlay,
};

use super::{
    Message, Row,
    items::{self, Item, Kind},
    layout::{self, Laid, Slot},
};
use crate::{apps, edge::Edge};

/// Above an app dragged, the room for "Remove" shown once a drop would
/// unpin it, and how wide that is at least.
const REMOVE_ROOM: f32 = 40.0;
const REMOVE_WIDTH: f32 = 120.0;

pub(super) struct Taken {
    pub key: String,
    /// It keeps its place, where the pointer would drop it.
    pub keeps_place: bool,
    /// How far from its icon's middle the pointer took it, at rest size.
    pub grab: (f32, f32),
    /// It was let go of over the dock with its icon's middle at a point of
    /// it.
    pub let_go: Option<(f32, f32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Gap {
    Before(String),
    End,
}

pub(super) struct Landing {
    pub key: String,
    pub from: (f32, f32),
    pub count: u64,
}

impl Row {
    pub(super) fn dragging(&self) -> bool {
        self.gap.is_some() || self.taken.is_some()
    }

    pub(super) fn room_of(&self, item: &Item) -> (f32, f32) {
        let room = match &self.taken {
            Some(taken) if taken.key == item.key && !taken.keeps_place => 0.0,
            _ => 1.0,
        };
        let gap = match &self.gap {
            Some(Gap::Before(key)) if *key == item.key => 1.0,
            _ => 0.0,
        };
        (room, gap)
    }

    pub(super) fn lift(&mut self, key: &str, x: f32, y: f32) {
        if self.taken.is_some() {
            return;
        }
        let (x, y) = self.in_dock_terms(x, y);
        let laid = self.laid();
        let rest = self.sizing().rest();
        let half = (Self::image_size() * rest).round() / 2.0;
        let grab = self
            .row
            .iter()
            .zip(&laid.slots)
            .find(|(item, _)| item.key == key)
            .map_or((0.0, 0.0), |(item, slot)| {
                let (middle_x, middle_y) = Self::icon_middle_of(item, slot, &laid);
                let at_rest = rest / slot.scale.max(f32::EPSILON);
                (
                    ((x - middle_x) * at_rest).clamp(-half, half),
                    ((y - middle_y) * at_rest).clamp(-half, half),
                )
            });
        // A finger held on the icon opened its menu before it moved on.
        self.menu_closed();
        self.zoom_to(false);
        self.hovered = None;
        self.lifts += 1;
        self.taken = Some(Taken {
            key: key.to_owned(),
            keeps_place: true,
            grab,
            let_go: None,
        });
    }

    /// The drag of the icon taken up ended: dropped on the dock it goes
    /// into its place, and dragged off it a pinned app is unpinned.
    pub(super) fn put_down(&mut self) {
        let Some(taken) = self.taken.take() else {
            return;
        };
        self.gap = None;
        self.drop_target = None;
        match taken.let_go {
            Some(at) => self.land(&taken.key, at),
            None => {
                if self.item(&taken.key).is_some_and(|item| item.pinned) {
                    Self::unpin(&taken.key);
                }
            }
        }
        self.hide_soon();
    }

    pub(super) fn put_back(&mut self) {
        self.taken = None;
        self.gap = None;
        self.drop_target = None;
        self.hide_soon();
    }

    fn land(&mut self, key: &str, at: (f32, f32)) {
        let laid = self.laid();
        let Some((item, slot)) = self
            .row
            .iter()
            .zip(&laid.slots)
            .find(|(item, _)| item.key == key)
        else {
            return;
        };
        let (middle_x, middle_y) = Self::icon_middle_of(item, slot, &laid);
        let count = self.landing.as_ref().map_or(0, |landing| landing.count + 1);
        self.landing = Some(Landing {
            key: key.to_owned(),
            from: (at.0 - middle_x, at.1 - middle_y),
            count,
        });
    }

    fn icon_middle_of(item: &Item, slot: &Slot, laid: &Laid) -> (f32, f32) {
        let (image, factor) = (Self::image_size(), Self::factor());
        let (width, height) = item.size(image, factor);
        let bottom = Self::height(laid) - Self::row_below() - layout::PLATE_PADDING;
        let top = bottom - height * slot.scale;
        (
            slot.x + width * slot.scale / 2.0,
            top + items::icon_middle(image, factor) * slot.scale,
        )
    }

    pub(super) fn carried_over(&mut self, app: bool, x: f32, y: f32) {
        let (x, _) = self.in_dock_terms(x, y);
        if !self.drag_inside {
            self.drag_inside = true;
            if self.visibility != super::hiding::Visibility::Always {
                self.reveal(true);
            }
        }
        if !app {
            self.drop_target = self.app_at(x);
            return;
        }
        let carried = self
            .taken
            .as_ref()
            .map(|taken| taken.key.clone())
            .unwrap_or_default();
        let gap = if self.over_trash(x) {
            None
        } else {
            self.drop_place(x, &carried).map(|(_, next)| next)
        };
        // Over its own slot, a dragged icon holds its place instead of opening
        // it up for a gap beside it.
        let home = self.at_home(gap.as_ref());
        if let Some(taken) = &mut self.taken {
            taken.keeps_place = home;
        }
        let gap = gap.filter(|_| !home);
        if gap.is_some() {
            // Icons growing under a pointer the drag has left behind would
            // bend the row out of shape.
            self.zoom_to(false);
        }
        self.gap = gap;
    }

    pub(super) fn carried_off(&mut self) {
        self.drag_inside = false;
        if let Some(taken) = &mut self.taken {
            taken.keeps_place = false;
        }
        self.gap = None;
        self.drop_target = None;
        self.hide_soon();
    }

    pub(super) fn dropped(&mut self, dropped: DropData, x: f32, y: f32) {
        let (x, y) = self.in_dock_terms(x, y);
        self.drag_inside = false;
        self.drop_target = None;
        let on_trash = self.over_item(x, Kind::Trash);
        match dropped {
            DropData::Text(key) => {
                if crate::apps::find(&key).is_none() || !Self::has_applet("apps") {
                    self.gap = None;
                    return;
                }
                if let Some(taken) = &mut self.taken {
                    taken.let_go = Some((x - taken.grab.0, y - taken.grab.1));
                }
                if on_trash && self.over_trash(x) {
                    Self::unpin(&key);
                } else {
                    self.drop_app(&key, x);
                    self.move_into_gap(&key);
                }
                if self.taken.is_none() {
                    self.gap = None;
                }
            }
            DropData::Files(uris) => {
                if on_trash {
                    super::trash::throw_away(&uris);
                    return;
                }
                // On an app's icon, the app opens them.
                if let Some(key) = self.app_at(x) {
                    self.open_with(&key, &uris);
                    return;
                }
                for path in uris
                    .iter()
                    .filter_map(|uri| meridian_desktop::exec::path_of_uri(uri))
                {
                    self.file_dropped(&path, x);
                }
            }
            // Never taken over it.
            DropData::Internal(_) => self.gap = None,
        }
    }

    fn file_dropped(&mut self, path: &Path, x: f32) {
        if path.is_dir() {
            Self::add_folder(path);
            return;
        }
        let Some(id) = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            return;
        };
        if id.ends_with(".desktop") && crate::apps::find(&id).is_some() {
            self.drop_app(&id, x);
        }
    }

    fn open_with(&mut self, key: &str, uris: &[String]) {
        let Some(app) = self.item(key).and_then(|item| item.app.clone()) else {
            return;
        };
        self.hop(key);
        crate::apps::open_with(
            &app,
            uris.iter()
                .map(|uri| meridian_desktop::Target::of_uri(uri))
                .collect(),
        );
    }

    /// Pins the app at the place among the pinned ones that `x`, across the
    /// row, falls on; one running and not pinned, let go past them, stays
    /// so.
    fn drop_app(&self, id: &str, x: f32) {
        if !Self::has_applet("apps") {
            return;
        }
        let mut ids = apps::pinned();
        ids.retain(|kept| kept != id);
        if let Some((before, _)) = self.drop_place(x, id) {
            ids.insert(before.min(ids.len()), id.to_owned());
        }
        apps::set_pinned(&ids);
    }

    /// The icon of `key`, taken up and dropped in the gap, is there at once,
    /// for it to land in its place before the pinned apps come back in
    /// their order.
    fn move_into_gap(&mut self, key: &str) {
        if self.taken.as_ref().is_none_or(|taken| taken.key != key) {
            return;
        }
        let (Some(gap), Some(from)) = (
            self.gap.clone(),
            self.row.iter().position(|item| item.key == key),
        ) else {
            return;
        };
        let item = self.row.remove(from);
        let to = match gap {
            Gap::Before(next) => self
                .row
                .iter()
                .position(|item| item.key == next)
                .unwrap_or(self.row.len()),
            Gap::End => self.row.len(),
        };
        self.row.insert(to, item);
    }

    fn over_item(&self, x: f32, kind: Kind) -> bool {
        let laid = self.laid();
        let (image, factor) = (Self::image_size(), Self::factor());
        self.row.iter().zip(&laid.slots).any(|(item, slot)| {
            let (width, _) = item.size(image, factor);
            item.kind == kind && (slot.x..slot.x + width * slot.scale).contains(&x)
        })
    }

    fn over_trash(&self, x: f32) -> bool {
        let laid = self.laid();
        let (image, factor) = (Self::image_size(), Self::factor());
        self.row
            .iter()
            .zip(&laid.slots)
            .find(|(item, _)| item.kind == Kind::Trash)
            .is_some_and(|(item, slot)| {
                let (width, _) = item.size(image, factor);
                x > slot.x + width * slot.scale / 2.0
            })
    }

    fn app_at(&self, x: f32) -> Option<String> {
        let laid = self.laid();
        let (image, factor) = (Self::image_size(), Self::factor());
        self.row
            .iter()
            .zip(&laid.slots)
            .find(|(item, slot)| {
                let (width, _) = item.size(image, factor);
                item.kind == Kind::App
                    && item.app.is_some()
                    && (slot.x..slot.x + width * slot.scale).contains(&x)
            })
            .map(|(item, _)| item.key.clone())
    }

    fn after_apps(&self) -> Gap {
        let placed = Self::applets();
        let last_app = self
            .row
            .iter()
            .rposition(|item| item.kind == Kind::App && !item.leaving);
        // Without apps, what follows where they are placed.
        let start = last_app.map_or_else(
            || {
                let before_apps: Vec<&str> = placed
                    .iter()
                    .take_while(|instance| *instance != "apps")
                    .map(String::as_str)
                    .collect();
                self.row
                    .iter()
                    .position(|item| {
                        !before_apps
                            .iter()
                            .any(|instance| placed_as(item) == *instance)
                    })
                    .unwrap_or(self.row.len())
            },
            |last| last + 1,
        );
        self.row[start.min(self.row.len())..]
            .iter()
            .find(|item| !item.leaving)
            .map_or(Gap::End, |item| Gap::Before(item.key.clone()))
    }

    /// Where app `id` dropped at `x` goes: after how many of the pinned
    /// apps, and before which icon. Past the apps, anywhere on the dock, it
    /// goes after the pinned ones, but for a running app not pinned, which
    /// keeps its place there and gets none. Icons are taken where they
    /// would be without the gaps, so that a gap opening does not move where
    /// it is. Nowhere without the apps on the dock.
    pub(super) fn drop_place(&self, x: f32, id: &str) -> Option<(usize, Gap)> {
        if !Self::has_applet("apps") {
            return None;
        }
        let laid = self.laid();
        let after_apps = self.after_apps();
        let (image, factor) = (Self::image_size(), Self::factor());
        let (mut apart, mut before, mut next) = (0.0, 0, None);
        for (item, slot) in self.row.iter().zip(&laid.slots) {
            apart += slot.gap;
            let (width, _) = item.size(image, factor);
            let centre = slot.x - apart + width * slot.scale / 2.0;
            if after_apps == Gap::Before(item.key.clone()) {
                next.get_or_insert_with(|| after_apps.clone());
                if x > centre {
                    let unpinned = self
                        .row
                        .iter()
                        .any(|item| item.key == id && item.kind == Kind::App && !item.pinned);
                    return (!unpinned).then_some((before, next.unwrap_or(Gap::End)));
                }
                continue;
            }
            if item.kind != Kind::App || item.key == id || item.leaving {
                continue;
            }
            if item.pinned && x > centre {
                before += 1;
            } else {
                next.get_or_insert_with(|| Gap::Before(item.key.clone()));
            }
        }
        Some((before, next.unwrap_or(after_apps)))
    }

    /// Whether a gap at `gap` is where the icon taken up was: before the
    /// icon after it, or past the pinned apps, for one not pinned.
    fn at_home(&self, gap: Option<&Gap>) -> bool {
        let Some(taken) = &self.taken else {
            return false;
        };
        let Some(at) = self.row.iter().position(|item| item.key == taken.key) else {
            return false;
        };
        if !self.row[at].pinned {
            return gap.is_none();
        }
        let after_apps = self.after_apps();
        let after = self.row[at + 1..]
            .iter()
            .filter(|item| !item.leaving)
            .find_map(|item| {
                let here = Gap::Before(item.key.clone());
                (here == after_apps || item.kind == Kind::App).then_some(here)
            });
        gap == Some(&after.unwrap_or(after_apps))
    }

    pub(super) fn drag_icon(
        &self,
        item: &Item,
        grown: f32,
    ) -> impl Fn(&DragPreview) -> View<Message> + 'static {
        let (image, factor) = (Self::image_size(), Self::factor());
        let rest = self.sizing().rest();
        let size = (image * rest).round();
        let room = (size * (grown - 1.0)).ceil().max(0.0);
        let above = REMOVE_ROOM.max(room);
        let width = (size + 2.0 * room).max(REMOVE_WIDTH);
        let (face, pinned) = (item.face.clone(), item.pinned);
        let (along, across) = item.size(image, factor);
        let middle = (along / 2.0, items::icon_middle(image, factor));
        let edge = self.edge();
        let lifted = self.lifts;
        move |lifting: &DragPreview| {
            // Held where the pointer took it, for it to leave its place
            // without a jump; on a side, its place is turned a quarter.
            let half = size / 2.0;
            let (middle_x, middle_y) = match edge {
                Edge::Left => (across - middle.1, middle.0),
                Edge::Right => (middle.1, middle.0),
                Edge::Top | Edge::Bottom => middle,
            };
            let (dx, dy) = (
                ((lifting.from.0 - middle_x) * rest).clamp(-half, half),
                ((lifting.from.1 - middle_y) * rest).clamp(-half, half),
            );
            let mut layers = vec![
                face.view(size)
                    .enter_scaled(grown, lifted)
                    .animate(Spring::QUICK)
                    .align(Align::Center, Align::Start)
                    .margin(meridian_toolkit::Insets {
                        top: above,
                        ..meridian_toolkit::Insets::default()
                    }),
            ];
            if pinned {
                layers.push(
                    items::name_pill(&tr!("remove"))
                        .opacity(if lifting.taken { 0.0 } else { 1.0 })
                        .animate(Spring::QUICK)
                        .align(Align::Center, Align::Start)
                        .margin(meridian_toolkit::Insets {
                            top: above - REMOVE_ROOM,
                            ..meridian_toolkit::Insets::default()
                        }),
                );
            }
            overlay(layers)
                .min_size(width, above + size + room)
                .drag_hotspot(width / 2.0 + dx, above + half + dy)
                .into()
        }
    }

    /// `view`, the icon of `item` drawn `scale` times as large as it is
    /// laid out, carried off by a drag while it is a pinned or running app.
    pub(super) fn carrying(&self, item: &Item, scale: f32, view: View<Message>) -> View<Message> {
        if item.kind != Kind::App || item.app.is_none() {
            return view;
        }
        let rest = self.sizing().rest();
        let grown = (scale / rest).max(1.0);
        let key = item.key.clone();
        let carried = view
            .draggable(item.key.clone(), self.drag_icon(item, grown))
            .on_drag(move |drag| match drag.phase {
                DragPhase::Began | DragPhase::Moved => {
                    Message::Lifted(key.clone(), drag.x - drag.dx, drag.y - drag.dy)
                }
                DragPhase::Ended => Message::Ended,
                DragPhase::Refused => Message::PutBack,
            });
        // Dragged off the dock and let go, a pinned app is unpinned: its
        // icon fades out where released instead of sliding back.
        if item.pinned {
            carried.discard_on_cancel()
        } else {
            carried
        }
    }
}

fn placed_as(item: &Item) -> &str {
    match item.kind {
        Kind::Launcher => "show-apps",
        Kind::Trash => "trash",
        Kind::App => "apps",
        Kind::Minimized => "minimized",
        Kind::Stack => "folders",
        Kind::Device => "drives",
        Kind::Line => item.key.strip_prefix(super::LINE_KEY).unwrap_or_default(),
        Kind::Space => item.key.strip_prefix(super::SPACE_KEY).unwrap_or_default(),
        Kind::Program | Kind::Applet => item
            .key
            .split_once(':')
            .map_or("", |(_, instance)| instance),
    }
}

pub(super) fn carried(apps: bool, carry: &DropEvent) -> Option<Message> {
    let app = match &carry.carried {
        DragData::Files => false,
        // Text that is no installed app's id, as a folder of the app grid,
        // is not pinned, nor anything without the apps there.
        DragData::Text(Some(key)) => {
            if crate::apps::find(key).is_none() || !apps {
                return None;
            }
            true
        }
        DragData::Text(None) => apps,
        DragData::Internal(_) => return None,
    };
    Some(match &carry.phase {
        DropPhase::Over => Message::CarriedOver(app, carry.x, carry.y),
        DropPhase::Left => Message::CarriedOff,
        DropPhase::Dropped(dropped) => Message::Dropped(dropped.clone(), carry.x, carry.y),
    })
}
