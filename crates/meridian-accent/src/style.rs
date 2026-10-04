use std::{cell::RefCell, rc::Rc};

use gtk::{gdk, prelude::*};

use crate::{app_css, from_settings};

type Listener = Box<dyn Fn(u32)>;

/// A display's styles in the accent there is, beyond libadwaita's, followed
/// as it changes.
pub struct Style {
    provider: gtk::CssProvider,
    interface: Option<gio::Settings>,
    appearance: Option<gio::Settings>,
    listeners: RefCell<Vec<Listener>>,
}

impl Style {
    pub fn follow(display: &gdk::Display) -> Rc<Self> {
        let style = Rc::new(Self {
            provider: gtk::CssProvider::new(),
            interface: installed("org.gnome.desktop.interface"),
            appearance: installed("org.meridian.appearance"),
            listeners: RefCell::default(),
        });
        gtk::style_context_add_provider_for_display(
            display,
            &style.provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        style.load();
        for settings in [&style.interface, &style.appearance].into_iter().flatten() {
            let weak = Rc::downgrade(&style);
            settings.connect_changed(None, move |_, key| {
                if matches!(
                    key,
                    "accent-color" | "color-scheme" | "accent-from-wallpaper" | "wallpaper-accent"
                ) && let Some(style) = weak.upgrade()
                {
                    style.load();
                }
            });
        }
        style
    }

    pub fn accent(&self) -> u32 {
        from_settings(self.interface.as_ref(), self.appearance.as_ref())
    }

    /// Calls `listener` with the accent whenever it may have changed.
    pub fn connect_changed(&self, listener: impl Fn(u32) + 'static) {
        self.listeners.borrow_mut().push(Box::new(listener));
    }

    fn load(&self) {
        let accent = self.accent();
        self.provider.load_from_string(&app_css(accent));
        for listener in self.listeners.borrow().iter() {
            listener(accent);
        }
    }
}

fn installed(schema: &str) -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(schema, true)?;
    Some(gio::Settings::new(schema))
}
