//! The cursor theme of the style in use, while one is chosen for the light
//! style and one for the dark.

use std::rc::Rc;

use gio::prelude::*;

use crate::motion;

pub struct Cursor {
    interface: gio::Settings,
    appearance: gio::Settings,
}

impl Cursor {
    pub fn follow() -> Option<Rc<Self>> {
        let appearance = motion::appearance()
            .filter(|appearance| motion::has_key(appearance, "cursor-theme-dark"))?;
        let interface = motion::settings_if_installed("org.gnome.desktop.interface")?;
        let cursor = Rc::new(Self {
            interface,
            appearance,
        });
        let weak = Rc::downgrade(&cursor);
        cursor
            .interface
            .connect_changed(Some("color-scheme"), move |_, _| {
                if let Some(cursor) = weak.upgrade() {
                    cursor.show();
                }
            });
        let weak = Rc::downgrade(&cursor);
        cursor.appearance.connect_changed(None, move |_, key| {
            if matches!(key, "cursor-theme-light" | "cursor-theme-dark")
                && let Some(cursor) = weak.upgrade()
            {
                cursor.show();
            }
        });
        cursor.show();
        Some(cursor)
    }

    fn show(&self) {
        let [light, dark] =
            ["cursor-theme-light", "cursor-theme-dark"].map(|key| self.appearance.string(key));
        if light.is_empty() || dark.is_empty() {
            return;
        }
        let shown = if self.interface.string("color-scheme") == "prefer-dark" {
            dark
        } else {
            light
        };
        if self.interface.string("cursor-theme") != shown {
            let _ = self.interface.set_string("cursor-theme", &shown);
        }
    }
}
