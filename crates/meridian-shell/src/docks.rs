//! One dock on the display the compositor puts panels on, or one on every
//! display when `org.meridian.dock all-displays` is set.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use gtk::gdk;

use crate::{Shell, dock::Dock, launcher::Launcher};

pub struct Docks {
    shell: Rc<Shell>,
    application: adw::Application,
    settings: Option<gio::Settings>,
    monitors: gio::ListModel,
    launcher: Rc<Launcher>,
    docks: RefCell<Vec<Rc<Dock>>>,
}

impl Docks {
    pub fn new(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        let settings = crate::motion::settings_if_installed("org.meridian.dock");
        if settings.is_none() {
            glib::g_warning!(
                crate::LOG_DOMAIN,
                "org.meridian.dock is not installed, so nothing can be pinned"
            );
        }
        crate::dock::load_style();
        let docks = Rc::new(Self {
            shell: Rc::clone(shell),
            application: application.clone(),
            launcher: Launcher::new(shell, application, settings.as_ref()),
            settings,
            monitors: gdk::Display::default().map_or_else(
                || gio::ListStore::new::<gdk::Monitor>().upcast(),
                |display| display.monitors(),
            ),
            docks: RefCell::default(),
        });
        if let Some(settings) = &docks.settings {
            let weak = Rc::downgrade(&docks);
            settings.connect_changed(Some("all-displays"), move |_, _| {
                if let Some(docks) = weak.upgrade() {
                    docks.rebuild();
                }
            });
        }
        let weak = Rc::downgrade(&docks);
        docks.monitors.connect_items_changed(move |_, _, _, _| {
            if let Some(docks) = weak.upgrade()
                && docks.on_every_display()
            {
                docks.rebuild();
            }
        });
        docks.rebuild();
        // Meridian's shortcut for Show Apps: on the first dock's display.
        let show_apps = gio::SimpleAction::new("show-apps", None);
        let weak = Rc::downgrade(&docks);
        show_apps.connect_activate(move |_, _| {
            let first = weak
                .upgrade()
                .and_then(|docks| docks.docks.borrow().first().cloned());
            if let Some(dock) = first {
                dock.toggle_launcher();
            }
        });
        application.add_action(&show_apps);
        docks
    }

    fn on_every_display(&self) -> bool {
        self.settings
            .as_ref()
            .is_some_and(|settings| settings.boolean("all-displays"))
    }

    fn rebuild(&self) {
        self.docks.take();
        let settings = self.settings.as_ref();
        let docks = if self.on_every_display() {
            self.monitors
                .iter::<gdk::Monitor>()
                .flatten()
                .map(|monitor| {
                    Dock::new(
                        &self.shell,
                        &self.application,
                        settings,
                        Some(&monitor),
                        &self.launcher,
                    )
                })
                .collect()
        } else {
            vec![Dock::new(
                &self.shell,
                &self.application,
                settings,
                None,
                &self.launcher,
            )]
        };
        self.docks.replace(docks);
    }
}
