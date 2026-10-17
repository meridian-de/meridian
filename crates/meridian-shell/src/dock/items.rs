//! An icon on the dock: an app, a minimized window's picture, a folder, a
//! drive, Show Apps, the Trash or an applet that is a program, with its name
//! over it while the pointer is on it, a dot under it while its app runs, and the clicks, drags and menus
//! it takes.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use gtk::{gdk, graphene};

use super::{Dock, built_ins::Hosted, dot::Dot, preview::Preview, stack::Folder};
use crate::{
    motion::{self, Fade, Spring, Sprung},
    program::Popups,
    slide::{Pose, Slide},
    wayland::Window,
};
use meridian_glass::{Corners, Tier};
use meridian_i18n::gettext;

const NAME_RADIUS: i32 = 12;

/// Above an app dragged, the room for "Remove" shown once a drop would
/// unpin it, and how wide that is at least.
const REMOVE_ROOM: i32 = 40;
const REMOVE_WIDTH: i32 = 120;
const REMOVE_DELAY_MSEC: u64 = 100;

/// The app's icon over the corner of a minimized window's picture, or of a
/// folder's, is this large beside an icon.
pub const BADGE_SIZE: f64 = 0.45;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    App,
    Minimized,
    Launcher,
    Stack,
    Device,
    Trash,
    Program,
    /// One that comes with the shell and shows more than an icon.
    Applet,
}

pub struct Item {
    pub kind: Kind,
    /// The desktop file id; for windows of no installed app "window:" and
    /// their app id, "minimized:" and the window's id, "stack:" and a
    /// folder's URI, "device:" and a drive's, "launcher:" for Show Apps,
    /// "trash:" for the Trash or "program:" and an applet's instance.
    pub key: String,
    pub button: gtk::Button,
    /// The icon, over the corner of the picture for a minimized window.
    pub image: gtk::Image,
    /// A minimized window's picture, in a square as large as an icon.
    pub preview: Option<Preview>,
    /// Over the corner of a folder's icon, the icon of what is newest in
    /// it.
    pub badge: Option<gtk::Image>,
    pub dot: Dot,
    /// The name over the icon while the pointer is on it: a tooltip would
    /// open below, over the dock.
    pub name: gtk::Popover,
    name_label: gtk::Label,
    pub app: RefCell<Option<gio_unix::DesktopAppInfo>>,
    pub pinned: Cell<bool>,
    pub windows: RefCell<Vec<u32>>,
    /// When the dock last started it, until a window comes.
    pub launched_at: Cell<Option<i64>>,
    pub windows_at_launch: Cell<usize>,
    /// When its last leap ends, once the dock stops waiting for it.
    pub lands_at: Cell<Option<i64>>,
    pub folder: Option<Folder>,
    /// An applet's menu and card, and through them its program.
    pub popups: RefCell<Option<Rc<Popups>>>,
    /// What a built-in applet shows in the icon's place, and its card.
    pub hosted: RefCell<Option<Hosted>>,
}

impl Item {
    pub fn set_name(&self, name: &str) {
        self.name_label.set_text(name);
        self.button
            .update_property(&[gtk::accessible::Property::Label(name)]);
    }

    /// Shows what `hosted` shows in the icon's place, and holds it.
    pub fn host(&self, hosted: Hosted) {
        self.image.set_visible(false);
        if let Some(column) = self.button.child().and_downcast::<gtk::Box>() {
            column.prepend(&hosted.content);
        }
        self.hosted.replace(Some(hosted));
    }

    /// Opens a built-in applet's card.
    pub fn open_card(&self) {
        if let Some(hosted) = self.hosted.borrow().as_ref() {
            hosted.card.popup();
        }
    }

    pub fn label_text(&self) -> String {
        self.name_label.text().to_string()
    }

    /// The app's icon; for a window of no installed app, the one it set.
    pub fn show_icon(&self, app: Option<&gio_unix::DesktopAppInfo>, windows: &[Window], size: i32) {
        let own = windows
            .iter()
            .find(|window| window.icon_image.is_some() || window.icon_name.is_some());
        if let Some(icon) = app.and_then(gio::prelude::AppInfoExt::icon) {
            self.image.set_from_gicon(&icon);
        } else if let Some(image) = own.and_then(|window| window.icon_image.as_ref()) {
            self.image.set_paintable(Some(image));
        } else if let Some(name) = own.and_then(|window| window.icon_name.as_deref()) {
            self.image.set_icon_name(Some(name));
        } else {
            self.image.set_icon_name(Some("application-x-executable"));
        }
        self.image.set_pixel_size(size);
    }

    /// A minimized window's picture, the app's icon over its corner;
    /// without a picture the icon stands for the window.
    pub fn show_preview(&self, preview: Option<&gdk::Texture>, size: i32) {
        let Some(shown) = &self.preview else {
            return;
        };
        shown.set_size(size);
        shown.set_texture(preview);
        let corner = if preview.is_some() {
            gtk::Align::End
        } else {
            gtk::Align::Center
        };
        self.image.set_halign(corner);
        self.image.set_valign(corner);
        if preview.is_some() {
            self.image
                .set_pixel_size((f64::from(size) * BADGE_SIZE).round() as i32);
        }
    }

    /// Where it shows the windows it stands for, in `within`: a minimized
    /// window's picture, otherwise the icon.
    pub fn window_place(&self, within: &impl IsA<gtk::Widget>) -> Option<graphene::Rect> {
        if let Some(preview) = &self.preview
            && let Some(picture) = preview.picture()
        {
            return Some(
                preview
                    .compute_transform(within)?
                    .transform_bounds(&picture),
            );
        }
        self.image.compute_bounds(within)
    }

    /// Lets go of what it watches.
    pub fn forget(&self) {
        if let Some(folder) = &self.folder {
            folder.forget();
        }
    }

    /// Takes it off the dock for good.
    pub fn remove(&self) {
        self.forget();
        // Off the row first: going from under the pointer, it hears the
        // pointer leave, which pops its name down.
        self.button.unparent();
        let children: Vec<gtk::Widget> =
            std::iter::successors(self.button.first_child(), gtk::Widget::next_sibling).collect();
        for child in children {
            if child.is::<gtk::Popover>() {
                child.unparent();
            }
        }
    }

    /// Stops the icon bouncing once it is down again, not in the air.
    pub fn land(&self) {
        let Some(launched) = self.launched_at.get() else {
            return;
        };
        if self.lands_at.get().is_some() {
            return;
        }
        let leap = f64::from(motion::at_speed(super::BOUNCE_MSEC)) * 1000.0;
        let leaps = ((glib::monotonic_time() - launched) as f64 / leap)
            .ceil()
            .max(1.0);
        self.lands_at.set(Some(launched + (leaps * leap) as i64));
    }
}

impl Dock {
    pub(super) fn make_item(self: &Rc<Self>, key: String, kind: Kind) -> Rc<Item> {
        let button = gtk::Button::builder().css_classes(["dock-item"]).build();
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let image = gtk::Image::new();
        let dot = Dot::new();
        let mut preview = None;
        let mut badge = None;
        match kind {
            Kind::Minimized => {
                let shown = Preview::new();
                let overlay = gtk::Overlay::builder().child(&shown).build();
                overlay.add_overlay(&image);
                column.append(&overlay);
                preview = Some(shown);
            }
            Kind::Stack => {
                let corner = gtk::Image::builder()
                    .halign(gtk::Align::End)
                    .valign(gtk::Align::End)
                    .build();
                let overlay = gtk::Overlay::builder().child(&image).build();
                overlay.add_overlay(&corner);
                column.append(&overlay);
                badge = Some(corner);
            }
            Kind::App
            | Kind::Launcher
            | Kind::Device
            | Kind::Trash
            | Kind::Program
            | Kind::Applet => {
                column.append(&image);
            }
        }
        column.append(&dot);
        button.set_child(Some(&column));

        let name_label = gtk::Label::new(None);
        let pill = gtk::Box::builder().css_classes(["dock-name-pill"]).build();
        pill.append(&name_label);
        let name = gtk::Popover::builder()
            .child(&pill)
            .autohide(false)
            .has_arrow(false)
            .position(gtk::PositionType::Top)
            .css_classes(["dock-name"])
            .can_target(false)
            .build();
        name.set_parent(&button);
        self.shell
            .glass
            .make(&pill, Corners::Radius(NAME_RADIUS), Tier::Bar);
        let folder = (kind == Kind::Stack)
            .then(|| Folder::new(key.strip_prefix(super::STACK_KEY).unwrap_or(&key)));
        let item = Rc::new(Item {
            kind,
            key,
            button,
            image,
            preview,
            badge,
            dot,
            name,
            name_label,
            app: RefCell::default(),
            pinned: Cell::new(false),
            windows: RefCell::default(),
            launched_at: Cell::new(None),
            windows_at_launch: Cell::new(0),
            lands_at: Cell::new(None),
            folder,
            popups: RefCell::default(),
            hosted: RefCell::default(),
        });
        self.take_clicks(&item);
        self.take_drags(&item);
        self.name_on_hover(&item);
        if let Some(folder) = &item.folder {
            self.follow_folder(&item, folder);
        }
        self.row.place(&item.button, None);
        item
    }

    fn take_clicks(self: &Rc<Self>, item: &Rc<Item>) {
        let (dock, weak_item) = (Rc::downgrade(self), Rc::downgrade(item));
        item.button.connect_clicked(move |_| {
            if let (Some(dock), Some(item)) = (dock.upgrade(), weak_item.upgrade()) {
                dock.on_clicked(&item);
            }
        });
        let others = gtk::GestureClick::builder().button(0).build();
        let (dock, weak_item) = (Rc::downgrade(self), Rc::downgrade(item));
        others.connect_pressed(move |gesture, _, _, _| {
            let (Some(dock), Some(item)) = (dock.upgrade(), weak_item.upgrade()) else {
                return;
            };
            match gesture.current_button() {
                gdk::BUTTON_MIDDLE if item.kind == Kind::Applet => {
                    if let Some(middle) = item
                        .hosted
                        .borrow()
                        .as_ref()
                        .and_then(|hosted| hosted.middle.as_ref())
                    {
                        middle();
                    }
                }
                gdk::BUTTON_MIDDLE => dock.launch(&item, true),
                gdk::BUTTON_SECONDARY => dock.show_menu(&item),
                _ => return,
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
        });
        item.button.add_controller(others);
    }

    fn take_drags(self: &Rc<Self>, item: &Rc<Item>) {
        let drag = gtk::DragSource::builder()
            .actions(gdk::DragAction::MOVE)
            .build();
        let pressed = Rc::new(Cell::new((0.0, 0.0)));
        let (weak_item, press) = (Rc::downgrade(item), Rc::clone(&pressed));
        drag.connect_prepare(move |_, x, y| {
            let item = weak_item.upgrade()?;
            if item.kind != Kind::App || item.app.borrow().is_none() {
                return None;
            }
            press.set((x, y));
            Some(carried_as(&item.key, item.pinned.get()))
        });
        let (dock, weak_item) = (Rc::downgrade(self), Rc::downgrade(item));
        drag.connect_drag_begin(move |_, drag| {
            if let (Some(dock), Some(item)) = (dock.upgrade(), weak_item.upgrade()) {
                dock.take_up(&item, drag, pressed.get());
            }
        });
        let refused = cancel_when_let_go(&drag, item.button.upcast_ref());
        // Dragged off the dock, a pinned app is unpinned.
        let (dock, weak_item) = (Rc::downgrade(self), Rc::downgrade(item));
        drag.connect_drag_end(move |_, _, _| {
            if let (Some(dock), Some(item)) = (dock.upgrade(), weak_item.upgrade())
                && !refused.replace(false)
                && !dock.dropped_here.get()
                && item.pinned.get()
            {
                dock.unpin(&item.key);
            }
            if let Some(dock) = dock.upgrade() {
                dock.put_back();
                dock.hide_soon();
            }
        });
        item.button.add_controller(drag);
    }

    fn take_up(self: &Rc<Self>, item: &Item, drag: &gdk::Drag, pressed: (f64, f64)) {
        self.dropped_here.set(false);
        // As wide as it shows, grown under the pointer or not.
        let shows = item
            .image
            .compute_bounds(&self.row)
            .map(|bounds| f64::from(bounds.width()));
        self.carry(item.button.upcast_ref());
        item.name.popdown();
        let size = (f64::from(item.image.pixel_size()) * self.rest_scale()).round() as i32;
        let icon = same_icon(&item.image);
        icon.set_pixel_size(size);
        // The icon as it is at rest, drawn as large as it had grown at
        // first: around it, the room it reaches into until it is back to
        // that, and above it the room for what a drop off the dock would do.
        let grown = shows.map_or(1.0, |shows| (shows / f64::from(size)).max(1.0));
        let room = (f64::from(size) * (grown - 1.0)).ceil() as i32;
        let above = REMOVE_ROOM.max(room);
        let width = (size + 2 * room).max(REMOVE_WIDTH);
        let shrinking = Slide::new(&icon);
        shrinking.set_halign(gtk::Align::Center);
        shrinking.set_valign(gtk::Align::Start);
        shrinking.set_margin_top(above);
        let carried = gtk::Overlay::builder()
            .child(&shrinking)
            .width_request(width)
            .height_request(above + size + room)
            .build();
        let hint = item.pinned.get().then(|| {
            let pill = gtk::Box::builder()
                .css_classes(["dock-name-pill"])
                .halign(gtk::Align::Center)
                .valign(gtk::Align::Start)
                .margin_top(above - REMOVE_ROOM)
                .opacity(0.0)
                .build();
            pill.append(&gtk::Label::new(Some(&gettext("Remove"))));
            carried.add_overlay(&pill);
            pill
        });
        // Held where the pointer took it, for it to leave its place without
        // a jump.
        let (dx, dy) = item
            .image
            .compute_bounds(&item.button)
            .map_or((0.0, 0.0), |bounds| {
                let scale = f64::from(size) / f64::from(item.image.pixel_size().max(1));
                let half = f64::from(size) / 2.0;
                (
                    ((pressed.0 - f64::from(bounds.center().x())) * scale).clamp(-half, half),
                    ((pressed.1 - f64::from(bounds.center().y())) * scale).clamp(-half, half),
                )
            });
        self.grab.set((dx, dy));
        // It shrinks about that point as the icons left on the dock do, once
        // it shows.
        let across = f64::from(size);
        let held = (across / 2.0 + dx, across / 2.0 + dy);
        let drawn = move |scale: f64| Pose::scaled_about(scale, held, (across, across));
        shrinking.set_pose(drawn(grown));
        let weak = shrinking.downgrade();
        let scale = Sprung::new(&shrinking, grown, move |scale| {
            if let Some(shrinking) = weak.upgrade() {
                shrinking.set_pose(drawn(scale));
            }
        });
        shrinking.connect_map(move |_| scale.to(1.0, Spring::QUICK, || ()));
        gtk::DragIcon::for_drag(drag).set_child(Some(&carried));
        if let Some(hint) = hint {
            self.shell
                .glass
                .make(&hint, Corners::Radius(NAME_RADIUS), Tier::Bar);
            hint_removal(drag, &Fade::new(&hint));
        }
        drag.set_hotspot(
            width / 2 + dx.round() as i32,
            above + size / 2 + dy.round() as i32,
        );
    }

    fn name_on_hover(self: &Rc<Self>, item: &Rc<Item>) {
        let hover = gtk::EventControllerMotion::new();
        let (dock, weak_item) = (Rc::downgrade(self), Rc::downgrade(item));
        hover.connect_enter(move |_, _, _| {
            // Not while an icon is dragged: the pointer comes over the one
            // taken up again as its place closes up.
            if let (Some(dock), Some(item)) = (dock.upgrade(), weak_item.upgrade())
                && crate::hover::pointer_over(&item.button)
                && !dock.menu_open.get()
                && !dock.dragging()
            {
                item.name.popup();
            }
        });
        let weak_item = Rc::downgrade(item);
        hover.connect_leave(move |_| {
            if let Some(item) = weak_item.upgrade() {
                item.name.popdown();
            }
        });
        item.button.add_controller(hover);
    }
}

fn same_icon(image: &gtk::Image) -> gtk::Image {
    match image.storage_type() {
        gtk::ImageType::Gicon => image.gicon().map(|icon| gtk::Image::from_gicon(&icon)),
        gtk::ImageType::Paintable => image
            .paintable()
            .map(|icon| gtk::Image::from_paintable(Some(&icon))),
        _ => image
            .icon_name()
            .map(|name| gtk::Image::from_icon_name(&name)),
    }
    .unwrap_or_else(|| gtk::Image::from_icon_name("application-x-executable"))
}

/// What a drag of the app named by `key` offers. A pinned one let go off
/// the dock is unpinned: it says so, for the compositor to fade its icon
/// there and not send it back.
fn carried_as(key: &str, pinned: bool) -> gdk::ContentProvider {
    let app = gdk::ContentProvider::for_value(&key.to_value());
    if !pinned {
        return app;
    }
    let thrown_away = gdk::ContentProvider::for_bytes(
        meridian_motion::THROWN_AWAY,
        &glib::Bytes::from_static(b""),
    );
    gdk::ContentProvider::new_union(&[app, thrown_away])
}

fn cancel_when_let_go(drag: &gtk::DragSource, widget: &gtk::Widget) -> Rc<Cell<bool>> {
    let refused = Rc::new(Cell::new(false));
    let let_go = gtk::EventControllerLegacy::new();
    let_go.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (weak_drag, turned_down) = (drag.downgrade(), Rc::clone(&refused));
    let_go.connect_event(move |_, event| {
        if event.event_type() == gdk::EventType::ButtonRelease
            && let Some(drag) = weak_drag.upgrade()
            && drag.drag().is_some()
        {
            turned_down.set(true);
            drag.drag_cancel();
        }
        glib::Propagation::Proceed
    });
    widget.add_controller(let_go);
    refused
}

/// Shows `hint` while nothing where the drag is would take it, so that a
/// drop there unpins the app; not at first, before even the dock has had
/// the time to take it.
fn hint_removal(drag: &gdk::Drag, hint: &Fade) {
    let show = |drag: &gdk::Drag, hint: &Fade| {
        hint.to(drag.selected_action().is_empty(), Spring::QUICK, || ());
    };
    let shown = hint.clone();
    drag.connect_selected_action_notify(move |drag| show(drag, &shown));
    let hint = hint.clone();
    glib::timeout_add_local_once(
        Duration::from_millis(REMOVE_DELAY_MSEC),
        glib::clone!(
            #[weak]
            drag,
            move || show(&drag, &hint)
        ),
    );
}
