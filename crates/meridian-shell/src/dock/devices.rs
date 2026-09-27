//! Drives plugged in, among the dock's applets before the Trash: each
//! opens to what is on it, and its menu ejects it.

use std::rc::Rc;

use adw::prelude::*;

use super::{
    Dock,
    items::{Item, Kind},
};

/// Before a mounted drive's root URI, in the key of its icon.
pub(super) const DEVICE_KEY: &str = "device:";

fn device_mounts() -> Vec<gio::Mount> {
    gio::VolumeMonitor::get()
        .mounts()
        .into_iter()
        .filter(|mount| {
            !mount.is_shadowed()
                && mount.root().is_native()
                && mount
                    .drive()
                    .is_none_or(|drive| drive.is_removable() || drive.can_eject())
        })
        .collect()
}

fn device_key(mount: &gio::Mount) -> String {
    format!("{DEVICE_KEY}{}", mount.root().uri())
}

fn mount_of(key: &str) -> Option<gio::Mount> {
    device_mounts()
        .into_iter()
        .find(|mount| device_key(mount) == key)
}

pub(super) fn ejects(key: &str) -> Option<bool> {
    let mount = mount_of(key)?;
    if mount.can_eject() {
        Some(true)
    } else {
        mount.can_unmount().then_some(false)
    }
}

impl Dock {
    pub(super) fn watch_devices(
        self: &Rc<Self>,
    ) -> (gio::VolumeMonitor, Vec<glib::SignalHandlerId>) {
        let monitor = gio::VolumeMonitor::get();
        let refresh = |dock: &std::rc::Weak<Self>| {
            let dock = dock.clone();
            move |_: &gio::VolumeMonitor, _: &gio::Mount| {
                if let Some(dock) = dock.upgrade() {
                    dock.refresh();
                }
            }
        };
        let dock = Rc::downgrade(self);
        let handlers = vec![
            monitor.connect_mount_added(refresh(&dock)),
            monitor.connect_mount_removed(refresh(&dock)),
            monitor.connect_mount_changed(refresh(&dock)),
        ];
        (monitor, handlers)
    }

    pub(super) fn reuse_devices(
        self: &Rc<Self>,
        arrived: &mut Vec<Rc<Item>>,
    ) -> (Vec<Rc<Item>>, Vec<Rc<Item>>) {
        let mut shown = self.devices.take();
        let mut devices = Vec::new();
        if self.setting_flag("show-devices", true) {
            for mount in device_mounts() {
                let item = self.reuse(&mut shown, device_key(&mount), Kind::Device, arrived);
                self.show_device(&item, &mount);
                devices.push(item);
            }
        }
        (devices, shown)
    }

    fn show_device(&self, item: &Item, mount: &gio::Mount) {
        item.image.set_from_gicon(&mount.icon());
        item.image.set_pixel_size(self.image_size());
        item.set_name(&mount.name());
    }

    pub(super) fn open_device(self: &Rc<Self>, item: &Item) {
        self.hop(item);
        super::open_uri(
            &self.window,
            item.key.strip_prefix(DEVICE_KEY).unwrap_or(&item.key),
        );
    }

    pub(super) fn eject_device(&self, key: &str) {
        let Some(mount) = mount_of(key) else {
            return;
        };
        let operation = gtk::MountOperation::new(Some(&self.window));
        let name = mount.name();
        let done = move |result: Result<(), glib::Error>| {
            if let Err(error) = result {
                glib::g_warning!(crate::LOG_DOMAIN, "cannot take {name} out: {error}");
            }
        };
        if mount.can_eject() {
            mount.eject_with_operation(
                gio::MountUnmountFlags::NONE,
                Some(&operation),
                gio::Cancellable::NONE,
                done,
            );
        } else {
            mount.unmount_with_operation(
                gio::MountUnmountFlags::NONE,
                Some(&operation),
                gio::Cancellable::NONE,
                done,
            );
        }
    }
}
