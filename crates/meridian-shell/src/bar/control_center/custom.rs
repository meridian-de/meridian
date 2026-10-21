//! Tiles the user makes, which run commands: a button runs one and closes
//! the card, a toggle one to switch on and another to switch off, and a
//! third tells whether it is on. That one runs as the card opens and
//! after each switch; it is on while it exits with 0, and the first line
//! it prints shows under the title. A toggle with none stays as it was
//! last switched.

use std::{collections::HashMap, ffi::OsStr, time::Duration};

use adw::prelude::*;
use meridian_toolkit::Sender;

use super::{Event, controls::Control};
use crate::{
    apps,
    bar::{Bars, Message},
    motion,
};

const SCHEMA: &str = "org.meridian.control-center";
const KEY: &str = "custom-tiles";
const DEFAULT_ICON: &str = "utilities-terminal-symbolic";
/// How long a check has to tell, before it is stopped.
const CHECK_TIME: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub(in crate::bar) enum Heard {
    Kept,
    Checked(String, Option<(bool, String)>),
    Ran(String),
}

pub(super) struct Made {
    toggle: bool,
    command: String,
    off_command: String,
    check: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Told {
    pub(super) on: bool,
    pub(super) line: String,
}

type Kept = (String, String, String, String, String, String, String);

pub(super) struct Custom {
    settings: Option<gio::Settings>,
    followed: Option<glib::SignalHandlerId>,
    controls: Vec<Control>,
    told: HashMap<String, Told>,
    checking: HashMap<String, glib::JoinHandle<()>>,
}

fn heard(heard: Heard) -> Message {
    Message::Center(Event::Custom(heard))
}

impl Custom {
    pub(super) fn new(sender: &Sender<Message>) -> Self {
        let settings = motion::settings_if_installed(SCHEMA);
        let followed = settings.as_ref().map(|settings| {
            let sender = sender.clone();
            settings.connect_changed(Some(KEY), move |_, _| sender.send(heard(Heard::Kept)))
        });
        let mut custom = Self {
            settings,
            followed,
            controls: Vec::new(),
            told: HashMap::new(),
            checking: HashMap::new(),
        };
        custom.controls = custom.kept();
        custom
    }

    fn kept(&self) -> Vec<Control> {
        let kept: Vec<Kept> = self
            .settings
            .as_ref()
            .map(|settings| settings.get(KEY))
            .unwrap_or_default();
        kept.into_iter()
            .map(|(id, title, icon, kind, command, off_command, check)| {
                let icon = if icon.is_empty() {
                    DEFAULT_ICON.to_owned()
                } else {
                    icon
                };
                let made = Made {
                    toggle: kind == "toggle",
                    command,
                    off_command,
                    check,
                };
                Control::made(&id, title, icon, made)
            })
            .collect()
    }

    pub(super) fn controls(&self) -> impl Iterator<Item = &Control> {
        self.controls.iter()
    }

    pub(super) fn told(&self, id: &str) -> Told {
        self.told.get(id).cloned().unwrap_or_default()
    }
}

impl Drop for Custom {
    fn drop(&mut self) {
        for (_, checking) in self.checking.drain() {
            checking.abort();
        }
        if let (Some(settings), Some(followed)) = (&self.settings, self.followed.take()) {
            settings.disconnect(followed);
        }
    }
}

impl Bars {
    pub(super) fn custom_heard(&mut self, event: Heard) {
        match event {
            Heard::Kept => {
                let custom = &mut self.center.custom;
                custom.controls = custom.kept();
                let ids: Vec<String> = custom
                    .controls
                    .iter()
                    .map(|control| control.id.clone().into_owned())
                    .collect();
                custom.told.retain(|id, _| ids.contains(id));
                custom.checking.retain(|id, _| ids.contains(id));
                for id in ids {
                    if !self.center.custom.told.contains_key(&id) {
                        self.check(&id);
                    }
                }
            }
            Heard::Checked(id, told) => {
                let custom = &mut self.center.custom;
                custom.checking.remove(&id);
                if let Some((on, line)) = told {
                    custom.told.insert(id, Told { on, line });
                }
            }
            Heard::Ran(id) => self.check(&id),
        }
    }

    pub(in crate::bar) fn check_made(&mut self) {
        let ids: Vec<String> = (self.center.custom.controls.iter())
            .map(|control| control.id.clone().into_owned())
            .collect();
        for id in ids {
            self.check(&id);
        }
    }

    fn check(&mut self, id: &str) {
        let custom = &mut self.center.custom;
        let Some(made) = (custom.controls.iter())
            .find(|control| control.id == id)
            .and_then(|control| control.made.as_ref())
            .filter(|made| !made.check.is_empty())
        else {
            return;
        };
        let (sender, command, id) = (self.sender.clone(), made.check.clone(), id.to_owned());
        let checked = id.clone();
        let checking = glib::spawn_future_local(async move {
            let told = check(&command).await;
            sender.send(heard(Heard::Checked(checked, told)));
        });
        if let Some(before) = custom.checking.insert(id, checking) {
            before.abort();
        }
    }

    pub(super) fn made_pressed(&mut self, id: &str) {
        let custom = &mut self.center.custom;
        let Some(made) = (custom.controls.iter())
            .find(|control| control.id == id)
            .and_then(|control| control.made.as_ref())
        else {
            return;
        };
        if !made.toggle {
            run(&made.command, || ());
            self.menu_closed();
            return;
        }
        let told = custom.told.entry(id.to_owned()).or_default();
        told.on = !told.on;
        let command = if told.on || made.off_command.is_empty() {
            &made.command
        } else {
            &made.off_command
        };
        let (sender, id) = (self.sender.clone(), id.to_owned());
        run(command, move || sender.send(heard(Heard::Ran(id))));
    }
}

async fn check(command: &str) -> Option<(bool, String)> {
    let process = gio::Subprocess::newv(
        &[OsStr::new("sh"), OsStr::new("-c"), OsStr::new(command)],
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    )
    .inspect_err(|error| tracing::warn!("cannot run {command:?}: {error}"))
    .ok()?;
    let finished = glib::future_with_timeout(CHECK_TIME, async {
        let (output, _) = process.communicate_utf8_future(None).await?;
        process.wait_future().await?;
        Ok::<_, glib::Error>(output)
    })
    .await;
    match finished {
        Ok(Ok(output)) => {
            let line = output
                .as_deref()
                .and_then(|output| output.lines().next())
                .unwrap_or_default()
                .trim()
                .to_owned();
            Some((process.is_successful(), line))
        }
        Ok(Err(error)) => {
            tracing::warn!("cannot hear from {command:?}: {error}");
            None
        }
        Err(_) => {
            tracing::warn!("{command:?} took too long to tell, stopped");
            process.force_exit();
            None
        }
    }
}

fn run(command: &str, ended: impl FnOnce() + 'static) {
    let started = gio::Subprocess::newv(
        &[OsStr::new("sh"), OsStr::new("-c"), OsStr::new(command)],
        gio::SubprocessFlags::NONE,
    );
    let process = match started {
        Ok(process) => process,
        Err(error) => {
            tracing::warn!("cannot run {command:?}: {error}");
            return;
        }
    };
    if let Some(pid) = process
        .identifier()
        .and_then(|pid| pid.as_str().parse::<u32>().ok())
    {
        glib::spawn_future_local(apps::put_in_scope("control-center-tile".to_owned(), pid));
    }
    glib::spawn_future_local(async move {
        let _ = process.wait_future().await;
        ended();
    });
}
