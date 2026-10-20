//! Drives plugged in, among the dock's applets before the Trash: each
//! opens to what is on it, and its menu ejects it.

use gio::prelude::*;
use meridian_toolkit::Sender;

use super::{Message, Row};
use crate::apps::Face;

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

pub(super) fn keys() -> Vec<String> {
    device_mounts().iter().map(device_key).collect()
}

pub(super) fn shown(key: &str) -> Option<(Face, String)> {
    let mount = mount_of(key)?;
    Some((Face::Icon(mount.icon()), mount.name().to_string()))
}

pub(super) fn ejects(key: &str) -> Option<bool> {
    let mount = mount_of(key)?;
    if mount.can_eject() {
        Some(true)
    } else {
        mount.can_unmount().then_some(false)
    }
}

pub(super) fn watch(sender: &Sender<Message>) -> (gio::VolumeMonitor, Vec<glib::SignalHandlerId>) {
    let monitor = gio::VolumeMonitor::get();
    let refresh = || {
        let sender = sender.clone();
        move |_: &gio::VolumeMonitor, _: &gio::Mount| sender.send(Message::Refresh)
    };
    let handlers = vec![
        monitor.connect_mount_added(refresh()),
        monitor.connect_mount_removed(refresh()),
        monitor.connect_mount_changed(refresh()),
    ];
    (monitor, handlers)
}

impl Row {
    pub(super) fn open_device(&mut self, key: &str) {
        self.hop(key);
        crate::apps::open_uri_on_display(key.strip_prefix(DEVICE_KEY).unwrap_or(key));
    }
}

pub(super) fn eject(key: &str) {
    let Some(mount) = mount_of(key) else {
        return;
    };
    let name = mount.name();
    let done = move |result: Result<(), glib::Error>| {
        if let Err(error) = result {
            tracing::warn!("cannot take {name} out: {error}");
        }
    };
    if mount.can_eject() {
        mount.eject_with_operation(
            gio::MountUnmountFlags::NONE,
            gio::MountOperation::NONE,
            gio::Cancellable::NONE,
            done,
        );
    } else {
        mount.unmount_with_operation(
            gio::MountUnmountFlags::NONE,
            gio::MountOperation::NONE,
            gio::Cancellable::NONE,
            done,
        );
    }
}
