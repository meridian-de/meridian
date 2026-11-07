//! Drives plugged in, among the dock's applets before the Trash: each
//! opens to what is on it, and its menu ejects it.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::Sender;

use super::{Message, Row};
use crate::{
    Shell,
    apps::Face,
    question::{Answer, Asked, Question, Typed},
};

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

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
        crate::apps::open_uri(key.strip_prefix(DEVICE_KEY).unwrap_or(key));
    }
}

pub(super) fn eject(shell: &Rc<Shell>, key: &str) {
    let Some(mount) = mount_of(key) else {
        return;
    };
    let name = mount.name().to_string();
    let operation = gio::MountOperation::new();
    let asking = Asking::follow(shell, &operation);
    let done = move |result: Result<(), glib::Error>| {
        asking.take_away();
        match result {
            Ok(()) => {}
            Err(error)
                if error.matches(gio::IOErrorEnum::FailedHandled)
                    || error.matches(gio::IOErrorEnum::Cancelled) => {}
            Err(error) => tell_failed(&name, error.message()),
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

struct Asking {
    shell: Weak<Shell>,
    operation: glib::WeakRef<gio::MountOperation>,
    asked: RefCell<Option<Asked>>,
    up: Cell<bool>,
}

impl Asking {
    fn follow(shell: &Rc<Shell>, operation: &gio::MountOperation) -> Rc<Self> {
        let asking = Rc::new(Self {
            shell: Rc::downgrade(shell),
            operation: operation.downgrade(),
            asked: RefCell::default(),
            up: Cell::new(false),
        });
        let held = Rc::clone(&asking);
        operation.connect_local("ask-question", false, move |values| {
            let message = values.get(1)?.get::<String>().ok()?;
            let choices = values.get(2)?.get::<Vec<String>>().ok()?;
            held.ask(&message, &choices, Answer::Suggested, &[]);
            None
        });
        let held = Rc::clone(&asking);
        operation.connect_local("show-processes", false, move |values| {
            // Asked again each second while the drive is busy, with the
            // processes then: the question up stays.
            if held.up.replace(true) {
                return None;
            }
            let message = values.get(1)?.get::<String>().ok()?;
            let pids = values.get(2).map(pids_of).unwrap_or_default();
            let choices = values.get(3)?.get::<Vec<String>>().ok()?;
            let held = Rc::clone(&held);
            glib::spawn_future_local(async move {
                let apps = gio::spawn_blocking(move || {
                    pids.into_iter()
                        .filter_map(|pid| crate::apps::app_of(pid.cast_unsigned()))
                        .collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
                // Taken out meanwhile, with nothing left to ask.
                if !held.up.get() {
                    return;
                }
                let names = held.shell.upgrade().map(|shell| app_names(&shell, apps));
                held.ask(
                    &message,
                    &choices,
                    Answer::Destructive,
                    &names.unwrap_or_default(),
                );
            });
            None
        });
        let held = Rc::clone(&asking);
        operation.connect_aborted(move |_| held.take_away());
        asking
    }

    fn ask(self: &Rc<Self>, message: &str, choices: &[String], kind: Answer, apps: &[String]) {
        let (Some(shell), Some(operation)) = (self.shell.upgrade(), self.operation.upgrade())
        else {
            return;
        };
        let [answer, _] = choices else {
            self.up.set(false);
            operation.reply(gio::MountOperationResult::Unhandled);
            return;
        };
        self.up.set(true);
        let (heading, body) = worded(message, apps);
        let question = Question {
            heading,
            body,
            answer: answer.clone(),
            kind,
            answer_by_default: false,
            typed: Typed::Nothing,
        };
        let (answered, left) = (Rc::downgrade(self), Rc::downgrade(self));
        let asked = question.ask_or_leave(
            &shell.questions,
            move |_| {
                if let Some(operation) = answered.upgrade().and_then(|asking| asking.taken()) {
                    operation.set_choice(0);
                    operation.reply(gio::MountOperationResult::Handled);
                }
            },
            move || {
                if let Some(operation) = left.upgrade().and_then(|asking| asking.taken()) {
                    operation.reply(gio::MountOperationResult::Aborted);
                }
            },
        );
        self.asked.replace(Some(asked));
    }

    fn taken(&self) -> Option<gio::MountOperation> {
        self.up.set(false);
        self.asked.take()?;
        self.operation.upgrade()
    }

    fn take_away(&self) {
        self.up.set(false);
        if let Some(asked) = self.asked.take() {
            asked.dismiss();
        }
    }
}

fn worded(message: &str, apps: &[String]) -> (String, String) {
    let (heading, said) = message.split_once('\n').unwrap_or((message, ""));
    let body = [said.trim()]
        .into_iter()
        .chain(apps.iter().map(String::as_str))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    (heading.to_owned(), body)
}

#[expect(
    unsafe_code,
    reason = "gio-rs makes nothing of the array of processes show-processes hands"
)]
#[expect(
    clippy::cast_ptr_alignment,
    reason = "an array's data is allocated as malloc aligns it, for any element"
)]
fn pids_of(value: &glib::Value) -> Vec<i32> {
    if value.type_().name() != "GArray" {
        return Vec::new();
    }
    // SAFETY: the value holds a GArray of GPid, an int on Unix, for as long
    // as the signal is emitted, which is longer than it is read here.
    unsafe {
        let array =
            glib::gobject_ffi::g_value_get_boxed(glib::translate::ToGlibPtr::to_glib_none(value).0)
                .cast::<glib::ffi::GArray>();
        if array.is_null() || (*array).data.is_null() {
            return Vec::new();
        }
        std::slice::from_raw_parts((*array).data.cast::<i32>(), (*array).len as usize).to_vec()
    }
}

fn app_names(shell: &Shell, apps: Vec<String>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for app in apps {
        let name = shell
            .apps
            .for_app_id(&app)
            .map_or(app, |info| info.display_name().to_string());
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn tell_failed(name: &str, why: &str) {
    let arguments = (
        gettext("Drives"),
        0_u32,
        "drive-removable-media-symbolic",
        gettext_f("{drive} was not taken out", &[("drive", name)]),
        why,
        Vec::<String>::new(),
        HashMap::<String, glib::Variant>::new(),
        -1_i32,
    )
        .to_variant();
    glib::spawn_future_local(async move {
        let told = async {
            gio::bus_get_future(gio::BusType::Session)
                .await?
                .call_future(
                    Some(NOTIFICATIONS),
                    NOTIFICATIONS_PATH,
                    NOTIFICATIONS,
                    "Notify",
                    Some(&arguments),
                    glib::VariantTy::new("(u)").ok(),
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
        };
        if let Err(error) = told.await {
            tracing::warn!("a drive not taken out was not told of: {error}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_s_question_is_headed_by_its_first_line_and_lists_the_apps_after() {
        let apps = ["Files".to_owned(), "Text Editor".to_owned()];
        assert_eq!(
            worded(
                "Volume is busy\nOne or more applications keep it busy.",
                &apps
            ),
            (
                "Volume is busy".to_owned(),
                "One or more applications keep it busy.\nFiles\nText Editor".to_owned()
            )
        );
        assert_eq!(
            worded("Take it out?", &[]),
            ("Take it out?".to_owned(), String::new())
        );
    }
}
