//! Rows that show a setting and write it back.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use glib::Variant;
use gtk::gdk;
use meridian_i18n::ngettext_f;

/// None when the schema is not installed, where making it would abort.
pub fn installed_settings(schema: &str) -> Option<gio::Settings> {
    let installed = gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(schema, true))
        .is_some();
    if !installed {
        tracing::warn!("settings schema {schema} is not installed");
        return None;
    }
    Some(gio::Settings::new(schema))
}

/// Binds a color button to a key holding a color as "#rrggbb".
pub fn bind_color(settings: &gio::Settings, key: &str, button: &gtk::ColorDialogButton) {
    settings
        .bind(key, button, "rgba")
        .mapping(|color, _| {
            gdk::RGBA::parse(color.str()?)
                .ok()
                .map(|rgba| rgba.to_value())
        })
        .set_mapping(|rgba, _| {
            let rgba = rgba.get::<gdk::RGBA>().ok()?;
            let channel = |value: f32| (value * 255.0).round() as u8;
            Some(
                format!(
                    "#{:02x}{:02x}{:02x}",
                    channel(rgba.red()),
                    channel(rgba.green()),
                    channel(rgba.blue())
                )
                .to_variant(),
            )
        })
        .build();
}

/// Binds a combo row to a key that takes one of a few values, given in the
/// order of the row's items. A value set elsewhere that is not among them
/// gets an item of its own, labeled by `describe`, since a combo row always
/// shows one of its items; keys that can hold no other value have none.
pub fn bind_choices(
    row: &adw::ComboRow,
    settings: &gio::Settings,
    key: &'static str,
    values: Vec<Variant>,
    describe: Option<fn(&Variant) -> String>,
) {
    let labels = row
        .model()
        .and_downcast::<gtk::StringList>()
        .expect("a combo row of strings");
    let values = Rc::new(RefCell::new(values));
    let showing = Rc::new(Cell::new(false));
    let show = {
        let (values, showing) = (Rc::clone(&values), Rc::clone(&showing));
        let row = row.downgrade();
        move |settings: &gio::Settings| {
            let Some(row) = row.upgrade() else {
                return;
            };
            let stored = settings.value(key);
            let mut values = values.borrow_mut();
            let index = values
                .iter()
                .position(|value| *value == stored)
                .unwrap_or_else(|| {
                    labels.append(
                        &describe.map_or_else(|| stored.to_string(), |describe| describe(&stored)),
                    );
                    values.push(stored);
                    values.len() - 1
                });
            drop(values);
            showing.set(true);
            row.set_selected(u32::try_from(index).unwrap_or(gtk::INVALID_LIST_POSITION));
            showing.set(false);
        }
    };
    show(settings);
    settings.connect_changed(Some(key), move |settings, _| show(settings));
    let settings = settings.clone();
    row.connect_selected_notify(move |row| {
        if showing.get() {
            return;
        }
        let chosen = values.borrow().get(row.selected() as usize).cloned();
        if let Some(value) = chosen {
            write(&settings, key, &value);
        }
    });
}

/// Binds a switch row to a key with more values than on and off: `off` is
/// one of them, anything else shows as on, and turning it on writes `on`.
pub fn bind_switch(
    row: &adw::SwitchRow,
    settings: &gio::Settings,
    key: &'static str,
    on: Variant,
    off: Variant,
) {
    let showing = Rc::new(Cell::new(false));
    let show = {
        let (showing, off) = (Rc::clone(&showing), off.clone());
        let row = row.downgrade();
        move |settings: &gio::Settings| {
            if let Some(row) = row.upgrade() {
                showing.set(true);
                row.set_active(settings.value(key) != off);
                showing.set(false);
            }
        }
    };
    show(settings);
    settings.connect_changed(Some(key), move |settings, _| show(settings));
    let settings = settings.clone();
    row.connect_active_notify(move |row| {
        if !showing.get() {
            write(&settings, key, if row.is_active() { &on } else { &off });
        }
    });
}

/// Binds an hour and a minute to a key of minutes after midnight.
pub fn bind_time(
    settings: &gio::Settings,
    key: &'static str,
    hour: &gtk::SpinButton,
    minute: &gtk::SpinButton,
) {
    let show = {
        let (hour, minute) = (hour.downgrade(), minute.downgrade());
        move |settings: &gio::Settings| {
            let (Some(hour), Some(minute)) = (hour.upgrade(), minute.upgrade()) else {
                return;
            };
            let minutes = settings.uint(key);
            hour.set_value(f64::from(minutes / 60));
            minute.set_value(f64::from(minutes % 60));
        }
    };
    show(settings);
    settings.connect_changed(Some(key), move |settings, _| show(settings));
    for spin in [hour, minute] {
        // As a clock shows it: 07:05.
        spin.connect_output(|spin| {
            spin.set_text(&format!("{:02}", spin.value_as_int()));
            glib::Propagation::Stop
        });
        let (settings, hour, minute) = (settings.clone(), hour.downgrade(), minute.downgrade());
        spin.connect_value_changed(move |_| {
            let (Some(hour), Some(minute)) = (hour.upgrade(), minute.upgrade()) else {
                return;
            };
            let minutes =
                u32::try_from(hour.value_as_int() * 60 + minute.value_as_int()).unwrap_or_default();
            if settings.uint(key) != minutes {
                let _ = settings.set_uint(key, minutes);
            }
        });
    }
}

pub fn write(settings: &gio::Settings, key: &str, value: &Variant) {
    if let Err(error) = settings.set_value(key, value) {
        tracing::warn!("cannot set {key}: {error}");
    }
}

/// "5 minutes", "1 hour", "45 seconds".
pub fn describe_seconds(seconds: &Variant) -> String {
    let value = seconds.get::<u32>().unwrap_or_default();
    if value.is_multiple_of(3600) {
        let hours = value / 3600;
        ngettext_f(
            "{hours} hour",
            "{hours} hours",
            hours,
            &[("hours", &hours.to_string())],
        )
    } else if value.is_multiple_of(60) {
        let minutes = value / 60;
        ngettext_f(
            "{minutes} minute",
            "{minutes} minutes",
            minutes,
            &[("minutes", &minutes.to_string())],
        )
    } else {
        ngettext_f(
            "{seconds} second",
            "{seconds} seconds",
            value,
            &[("seconds", &value.to_string())],
        )
    }
}

/// Builds the interface `name` from the resources.
pub fn builder(name: &str) -> gtk::Builder {
    gtk::Builder::from_resource(&format!("/org/meridian/Settings/{name}.ui"))
}

/// A flat icon button at the end of a row.
pub fn row_button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build()
}

/// The object `id` of `builder`, of the type it is known to be.
pub fn object<T: IsA<glib::Object>>(builder: &gtk::Builder, id: &str) -> T {
    builder
        .object(id)
        .unwrap_or_else(|| panic!("no {id} in the interface"))
}

/// Runs `show` now, and whenever the service's properties change or it
/// comes or goes.
pub fn follow(proxy: &gio::DBusProxy, show: impl Fn(&gio::DBusProxy) + 'static) {
    let show = Rc::new(show);
    show(proxy);
    let changed = Rc::clone(&show);
    proxy.connect_local("g-properties-changed", false, move |values| {
        if let Ok(proxy) = values[0].get::<gio::DBusProxy>() {
            changed(&proxy);
        }
        None
    });
    proxy.connect_notify_local(Some("g-name-owner"), move |proxy, _| show(proxy));
}

/// The name and icon of the app listed by `id`: from its entry while it is
/// installed, which keeps them, and as kept once it is removed.
pub fn app_name_and_icon(
    id: &str,
    entry: Option<&impl IsA<gio::AppInfo>>,
) -> (Option<String>, Option<gio::Icon>) {
    if let Some(entry) = entry {
        if let Some(display) = gtk::gdk::Display::default() {
            meridian_apps::keep(id, entry, &display);
        }
        return (Some(entry.display_name().to_string()), entry.icon());
    }
    let Some(kept) = meridian_apps::kept(id) else {
        return (None, None);
    };
    let icon = kept
        .icon
        .map(|icon| gio::FileIcon::new(&gio::File::for_path(icon)).upcast());
    (Some(kept.name), icon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_read_in_the_largest_whole_unit() {
        assert_eq!(describe_seconds(&420u32.to_variant()), "7 minutes");
        assert_eq!(describe_seconds(&3600u32.to_variant()), "1 hour");
        assert_eq!(describe_seconds(&45u32.to_variant()), "45 seconds");
    }
}
