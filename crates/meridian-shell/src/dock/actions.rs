//! What the dock takes from the pointer as a whole: apps and folders
//! dropped on it, the pointer that magnifies icons and brings a hidden dock
//! out, and the actions its menus run.

use std::rc::Rc;

use adw::prelude::*;
use gtk::gdk;

use super::{Dock, Visibility};
use crate::{apps, menu};

impl Dock {
    fn open_through(self: &Rc<Self>, picked: &gtk::Widget, closed: &gtk::Widget, button: u32) {
        if button != gdk::BUTTON_SECONDARY {
            return;
        }
        let item = std::iter::successors(Some(picked.clone()), gtk::Widget::parent)
            .find_map(|widget| self.item_of(&widget));
        if let Some(item) = item.filter(|item| item.button.upcast_ref::<gtk::Widget>() != closed) {
            self.show_menu(&item);
        }
    }

    pub(super) fn accept_drops(self: &Rc<Self>) {
        let drop = gtk::DropTarget::new(
            glib::Type::INVALID,
            gdk::DragAction::MOVE | gdk::DragAction::COPY,
        );
        // Files come with their names as text too, which is no app.
        drop.set_types(&[gdk::FileList::static_type(), String::static_type()]);
        let dock = Rc::downgrade(self);
        drop.connect_drop(move |_, value, x, y| {
            let Some(dock) = dock.upgrade() else {
                return false;
            };
            // Text that is no installed app's id, as a folder of the app
            // grid, is not pinned, nor anything without the apps there.
            if value.get::<String>().is_ok_and(|key| {
                gio_unix::DesktopAppInfo::new(&key).is_none() || !dock.has_applet("apps")
            }) {
                dock.dropped();
                return false;
            }
            dock.dropped_here.set(true);
            let (dx, dy) = dock.grab.get();
            dock.let_go.set(Some((x - dx, y - dy)));
            if let Ok(key) = value.get::<String>() {
                dock.drop_app(&key, x);
                dock.dropped();
                return true;
            }
            // Folders dropped from a file manager join the applets, desktop
            // files the apps when they are installed ones.
            if let Ok(files) = value.get::<gdk::FileList>() {
                dock.mark_drop_target(None);
                // On an app's icon, the app opens them.
                if let Some(item) = dock.app_at(x) {
                    dock.open_with(&item, &files.files());
                    return true;
                }
                for file in files.files() {
                    if file.query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
                        == gio::FileType::Directory
                    {
                        dock.add_folder(&file);
                        continue;
                    }
                    let Some(id) = file
                        .basename()
                        .map(|name| name.to_string_lossy().into_owned())
                    else {
                        continue;
                    };
                    if id.ends_with(".desktop") && gio_unix::DesktopAppInfo::new(&id).is_some() {
                        dock.drop_app(&id, x);
                    }
                }
            }
            true
        });
        self.row.add_controller(drop);
    }

    pub(super) fn add_actions(self: &Rc<Self>) {
        let actions = gio::SimpleActionGroup::new();
        for name in ["open-trash", "empty-trash"] {
            let action = gio::SimpleAction::new(name, None);
            let dock = Rc::downgrade(self);
            action.connect_activate(move |action, _| {
                let Some(dock) = dock.upgrade() else {
                    return;
                };
                if action.name() == "empty-trash" {
                    super::trash::empty_trash(&dock.shell);
                } else if let Some(trash) = dock.trash.borrow().clone() {
                    dock.on_clicked(&trash);
                }
            });
            actions.add_action(&action);
        }
        for name in [
            "new-window",
            "pin",
            "unpin",
            "quit",
            "open-stack",
            "remove-stack",
            "open-device",
            "eject-device",
        ] {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let dock = Rc::downgrade(self);
            action.connect_activate(move |action, parameter| {
                if let (Some(dock), Some(key)) = (
                    dock.upgrade(),
                    parameter.and_then(glib::Variant::get::<String>),
                ) {
                    dock.run_action(&action.name(), &key);
                }
            });
            actions.add_action(&action);
        }
        for name in ["focus", "close-window"] {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::UINT32));
            let dock = Rc::downgrade(self);
            action.connect_activate(move |action, parameter| {
                let (Some(dock), Some(id)) = (
                    dock.upgrade(),
                    parameter.and_then(glib::Variant::get::<u32>),
                ) else {
                    return;
                };
                if action.name() == "focus" {
                    dock.shell.wayland.activate(id);
                } else {
                    dock.shell.wayland.close(id);
                }
            });
            actions.add_action(&action);
        }
        // One of the actions an app's desktop entry offers.
        let run = gio::SimpleAction::new("run", glib::VariantTy::new("(ss)").ok());
        let dock = Rc::downgrade(self);
        run.connect_activate(move |_, parameter| {
            let chosen = parameter.and_then(glib::Variant::get::<(String, String)>);
            let (Some(dock), Some((key, action))) = (dock.upgrade(), chosen) else {
                return;
            };
            let app = dock
                .items
                .borrow()
                .iter()
                .find(|item| item.key == key)
                .and_then(|item| item.app.borrow().clone());
            if let Some(app) = app {
                app.launch_action(
                    &action,
                    Some(&apps::launch_context(&WidgetExt::display(&dock.window))),
                );
            }
        });
        actions.add_action(&run);
        self.window.insert_action_group("dock", Some(&actions));
    }

    fn run_action(self: &Rc<Self>, action: &str, key: &str) {
        match action {
            "unpin" => self.unpin(key),
            "open-stack" => self.open_or_remove_stack(key, true),
            "remove-stack" => self.open_or_remove_stack(key, false),
            "eject-device" => self.eject_device(key),
            "open-device" => {
                let item = self
                    .devices
                    .borrow()
                    .iter()
                    .find(|item| item.key == key)
                    .cloned();
                if let Some(item) = item {
                    self.open_device(&item);
                }
            }
            _ => {
                let Some(item) = self
                    .items
                    .borrow()
                    .iter()
                    .find(|item| item.key == key)
                    .cloned()
                else {
                    return;
                };
                match action {
                    "new-window" => self.launch(&item, true),
                    "pin" => {
                        let mut ids = self.pinned();
                        if !ids.iter().any(|id| id == key) {
                            ids.push(key.to_owned());
                            self.set_pinned(&ids);
                        }
                    }
                    "quit" => {
                        for window in self.windows_of(&item) {
                            self.shell.wayland.close(window.id);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub(super) fn follow_pointer(self: &Rc<Self>) {
        let dock = Rc::downgrade(self);
        menu::click_through(&self.window, move |picked, closed, button| {
            if let Some(dock) = dock.upgrade() {
                dock.open_through(picked, closed, button);
            }
        });
        let motion = gtk::EventControllerMotion::new();
        let dock = Rc::downgrade(self);
        motion.connect_enter(move |_, x, _| {
            let Some(dock) = dock.upgrade() else {
                return;
            };
            if !crate::hover::pointer_over(&dock.window) {
                return;
            }
            dock.pointer_inside.set(true);
            if dock.visibility.get() != Visibility::Always {
                dock.reveal(true);
            }
            // An open menu holds the icons where they were, so that it
            // stays by its own.
            if !dock.menu_open.get() && !dock.dragging() {
                dock.pointer_x.set(x - f64::from(dock.window.width()) / 2.0);
                dock.zoom_to(true);
            }
            dock.window.queue_draw();
        });
        let dock = Rc::downgrade(self);
        motion.connect_motion(move |_, x, _| {
            let Some(dock) = dock.upgrade() else {
                return;
            };
            // Laying out again sends a motion of its own.
            let pointer_x = x - f64::from(dock.window.width()) / 2.0;
            if (pointer_x - dock.pointer_x.get()).abs() > f64::EPSILON
                && dock.zoom.value() > 0.0
                && !dock.menu_open.get()
            {
                dock.pointer_x.set(pointer_x);
                dock.row.queue_allocate();
            }
            // Back from a drag, which took the growing away.
            if !dock.zoom_in.get() && !dock.menu_open.get() && !dock.dragging() {
                dock.pointer_x.set(pointer_x);
                dock.zoom_to(true);
            }
        });
        let dock = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            let Some(dock) = dock.upgrade() else {
                return;
            };
            if !dock.pointer_inside.replace(false) {
                return;
            }
            if !dock.menu_open.get() {
                dock.zoom_to(false);
            }
            dock.hide_soon();
            dock.window.queue_draw();
        });
        self.window.add_controller(motion);

        // Brought out by something dragged to the edge, as by the pointer.
        let drags = gtk::DropControllerMotion::new();
        let dock = Rc::downgrade(self);
        drags.connect_enter(move |_, _, _| {
            let Some(dock) = dock.upgrade() else {
                return;
            };
            dock.drag_inside.set(true);
            if dock.visibility.get() != Visibility::Always {
                dock.reveal(true);
            }
        });
        let dock = Rc::downgrade(self);
        drags.connect_leave(move |_| {
            if let Some(dock) = dock.upgrade() {
                dock.drag_inside.set(false);
                dock.hide_soon();
            }
        });
        self.window.add_controller(drags);
    }
}
