//! The applets in the dock that are programs: an icon each, opening the
//! menu and the card the program describes.

use std::rc::Rc;

use adw::prelude::*;
use meridian_applets::BuiltIn;

use super::{
    Dock, PROGRAM_KEY,
    items::{Item, Kind},
};
use crate::{
    menu::Opens,
    program::{self, Popups, Program},
};

impl Dock {
    pub(super) fn reuse_programs(
        self: &Rc<Self>,
        arrived: &mut Vec<Rc<Item>>,
    ) -> (Vec<Rc<Item>>, Vec<Rc<Item>>) {
        let mut shown = self.programs.take();
        let panel = crate::motion::settings_if_installed(meridian_applets::PANEL_SCHEMA);
        let mut programs = Vec::new();
        for instance in self.applets() {
            let kind = meridian_applets::kind(&instance);
            if BuiltIn::find(kind).is_some() {
                continue;
            }
            let Some(manifest) = self.program(kind) else {
                continue;
            };
            let key = format!("{PROGRAM_KEY}{instance}");
            // One approved at another commit is started again.
            if let Some(at) = shown.iter().position(|item| {
                item.key == key
                    && item
                        .popups
                        .borrow()
                        .as_ref()
                        .is_some_and(|popups| popups.program().folder() == manifest.folder)
            }) {
                programs.push(shown.remove(at));
                continue;
            }
            let item = self.make_item(key, Kind::Program);
            let settings = panel.as_ref().map_or_else(
                || serde_json::json!({}),
                |panel| {
                    program::settings_json(&meridian_applets::settings::values(
                        panel,
                        &instance,
                        &manifest.settings,
                    ))
                },
            );
            let program = Program::start(manifest, &instance, "dock", settings);
            let popups = Popups::new(
                &self.shell,
                &program,
                item.button.upcast_ref(),
                Opens::Upward,
            );
            for popover in popups.popovers() {
                self.hold_while_open(&item, &popover);
            }
            item.popups.replace(Some(popups));
            let (dock, weak) = (Rc::downgrade(self), Rc::downgrade(&item));
            program.connect_changed(move || {
                if let (Some(dock), Some(item)) = (dock.upgrade(), weak.upgrade()) {
                    dock.show_program(&item);
                }
            });
            self.show_program(&item);
            arrived.push(Rc::clone(&item));
            programs.push(item);
        }
        (programs, shown)
    }

    fn program(&self, kind: &str) -> Option<meridian_applets::program::Manifest> {
        self.enabled.borrow().as_ref()?.get(kind)
    }

    pub(super) fn programs_take_settings(&self, panel: &gio::Settings) {
        for item in self.programs.borrow().iter() {
            if let Some(popups) = item.popups.borrow().as_ref() {
                popups.program().take_settings(panel);
            }
        }
    }

    fn show_program(&self, item: &Item) {
        let Some(popups) = item.popups.borrow().clone() else {
            return;
        };
        popups.show();
        let (icon, urgent) = popups.icon_and_urgent();
        program::set_icon(
            &item.image,
            Some(icon.as_str()),
            "application-x-executable",
            &Rc::downgrade(popups.program()),
        );
        item.image.set_pixel_size(self.image_size());
        item.set_name(&popups.tooltip());
        super::set_class(&item.dot, "attention", urgent);
    }
}
