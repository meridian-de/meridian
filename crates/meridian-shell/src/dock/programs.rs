//! The applets in the dock that are programs: an icon each, opening the
//! menu and the card the program describes.

use std::path::PathBuf;

use meridian_applets::BuiltIn;
use meridian_toolkit::{View, style::Style};

use super::{
    Message, PROGRAM_KEY, Row,
    items::{Face, Item},
};
use crate::{
    motion,
    program::{self, Applet, Event, Popup, Program},
};

fn instance_of(key: &str) -> &str {
    key.strip_prefix(PROGRAM_KEY).unwrap_or(key)
}

impl Row {
    pub(super) fn follow_programs(&mut self, placed: &[String]) {
        let enabled = self.enabled.clone();
        let panel = motion::settings_if_installed(meridian_applets::PANEL_SCHEMA);
        let mut running = std::mem::take(&mut self.programs);
        for instance in placed {
            let kind = meridian_applets::kind(instance);
            if BuiltIn::find(kind).is_some() {
                continue;
            }
            let Some(manifest) = enabled.as_ref().and_then(|enabled| enabled.get(kind)) else {
                continue;
            };
            // One approved at another commit is started again.
            if let Some(applet) = running
                .remove(instance)
                .filter(|applet| applet.program().folder() == manifest.folder)
            {
                self.programs.insert(instance.clone(), applet);
                continue;
            }
            let settings = panel.as_ref().map_or_else(
                || serde_json::json!({}),
                |panel| {
                    program::settings_json(&meridian_applets::settings::values(
                        panel,
                        instance,
                        &manifest.settings,
                    ))
                },
            );
            let program = Program::start(manifest, instance, "dock", settings);
            let key = format!("{PROGRAM_KEY}{instance}");
            let applet = Applet::new(program, &self.shell.display, &self.sender, move |event| {
                Message::Program(key.clone(), event)
            });
            self.programs.insert(instance.clone(), applet);
        }
    }

    pub(super) fn runs_program(&self, instance: &str) -> bool {
        self.programs.contains_key(instance)
    }

    pub(super) fn programs_take_settings(&self, panel: &gio::Settings) {
        for applet in self.programs.values() {
            applet.program().take_settings(panel);
        }
    }

    pub(super) fn program_shown(&self, key: &str) -> Option<(Face, String, bool)> {
        let program = self.programs.get(instance_of(key))?.program();
        let icon = program.icon();
        let face = if icon.starts_with('/') {
            Face::Picture(PathBuf::from(icon))
        } else {
            Face::Named(icon)
        };
        Some((face, program.tooltip(), program.state().urgent))
    }

    pub(super) fn program_heard(&mut self, key: &str, event: Event) {
        let Some(applet) = self.programs.get_mut(instance_of(key)) else {
            return;
        };
        let changed = matches!(event, Event::Changed);
        if !applet.update(event) && self.menu.as_deref() == Some(key) {
            self.menu_closed();
        }
        if changed {
            self.update_item(key);
        }
    }

    pub(super) fn press_program(&mut self, key: &str, button: u32) {
        let Some(applet) = self.programs.get(instance_of(key)) else {
            return;
        };
        if let Some(popup) = applet.press(button) {
            self.open_popup(key.to_owned(), popup);
        }
    }

    fn open_popup(&mut self, key: String, popup: Popup) {
        if let Some(applet) = self.programs.get_mut(instance_of(&key)) {
            applet.opened(popup);
        }
        self.hovered = None;
        self.menu = Some(key);
    }

    pub(super) fn program_closed(&mut self, key: &str) {
        if let Some(applet) = self.programs.get_mut(instance_of(key)) {
            applet.closed();
        }
    }

    pub(super) fn program_popup(&self, style: &Style, item: &Item) -> Option<View<Message>> {
        self.programs.get(instance_of(&item.key))?.popup(style)
    }
}
