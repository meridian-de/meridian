//! Drives plugged in, among the dock's applets before the Trash: each
//! opens to what is on it, and its menu ejects it.

use std::{collections::HashMap, rc::Rc};

use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::Sender;

use super::{Message, Row};
use crate::{
    Shell,
    apps::Face,
    drives::{self, Mounted, NotTakenOut},
    notify,
    question::{Answer, Question, Typed},
};

/// Before a mounted drive's root address, in the key of its icon.
pub(super) const DEVICE_KEY: &str = "device:";

fn mounted_of(shell: &Shell, key: &str) -> Option<Mounted> {
    shell.drives.find(key.strip_prefix(DEVICE_KEY)?)
}

pub(super) fn keys(shell: &Shell) -> Vec<String> {
    shell
        .drives
        .mounted()
        .iter()
        .map(|mounted| format!("{DEVICE_KEY}{}", mounted.key))
        .collect()
}

pub(super) fn shown(shell: &Shell, key: &str) -> Option<(Face, String)> {
    let mounted = mounted_of(shell, key)?;
    Some((Face::Named(mounted.icon), mounted.name))
}

pub(super) fn ejects(shell: &Shell, key: &str) -> Option<bool> {
    Some(mounted_of(shell, key)?.ejects)
}

pub(super) fn watch(shell: &Shell, sender: &Sender<Message>) -> u64 {
    let sender = sender.clone();
    shell.drives.connect(move |before, now| {
        if drives::mounted_in(before) != drives::mounted_in(now) {
            sender.send(Message::Refresh);
        }
    })
}

impl Row {
    pub(super) fn open_device(&mut self, key: &str) {
        self.hop(key);
        crate::apps::open_uri(key.strip_prefix(DEVICE_KEY).unwrap_or(key));
    }
}

pub(super) fn eject(shell: &Rc<Shell>, key: &str) {
    let Some(mounted) = mounted_of(shell, key) else {
        return;
    };
    let shell = Rc::downgrade(shell);
    glib::spawn_future_local(async move {
        match drives::take_out(&mounted, false).await {
            Ok(()) => {}
            Err(NotTakenOut::Busy) => {
                if let Some(shell) = shell.upgrade() {
                    ask_while_busy(&shell, mounted).await;
                }
            }
            Err(NotTakenOut::Failed(why)) => tell_failed(&mounted.name, &why),
        }
    });
}

async fn ask_while_busy(shell: &Rc<Shell>, mounted: Mounted) {
    let root = mounted.root.clone();
    let apps = gio::spawn_blocking(move || {
        drives::holders(&root)
            .into_iter()
            .filter_map(crate::apps::app_of)
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    let body = std::iter::once(gettext(
        "Apps still have files open on it. What they have not written yet can be lost.",
    ))
    .chain(app_names(shell, apps))
    .collect::<Vec<_>>()
    .join("\n");
    let question = Question {
        heading: gettext_f("{drive} is in use", &[("drive", &mounted.name)]),
        body,
        answer: gettext("_Take Out Anyway"),
        kind: Answer::Destructive,
        answer_by_default: false,
        typed: Typed::Nothing,
    };
    question.ask(&shell.questions, move |_| {
        glib::spawn_future_local(async move {
            if let Err(not) = drives::take_out(&mounted, true).await {
                let why = match not {
                    NotTakenOut::Busy => gettext("Apps still use it."),
                    NotTakenOut::Failed(why) => why,
                };
                tell_failed(&mounted.name, &why);
            }
        });
    });
}

fn app_names(shell: &Shell, apps: Vec<String>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for app in apps {
        let name = shell.apps.for_app_id(&app).map_or(app, |info| info.name());
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn tell_failed(name: &str, why: &str) {
    let summary = gettext_f("{drive} was not taken out", &[("drive", name)]);
    let why = why.to_owned();
    glib::spawn_future_local(async move {
        let notice = notify::Notice {
            app: &gettext("Drives"),
            replaces: 0,
            icon: "drive-removable-media-symbolic",
            summary: &summary,
            body: &why,
            actions: &[],
            hints: HashMap::new(),
        };
        if let Err(error) = notify::post(notice).await {
            tracing::warn!("a drive not taken out was not told of: {error}");
        }
    });
}
