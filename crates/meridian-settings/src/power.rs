//! The power mode power-profiles-daemon keeps, the battery's percentage in
//! the top bar while `UPower` tells of a battery, and when the screen blanks
//! and locks.

use std::{collections::HashMap, rc::Rc};

use adw::prelude::*;

use crate::{
    LOG_DOMAIN,
    rows::{bind_choices, builder, describe_seconds, installed_settings, object},
};

const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const MODES: [(&str, &str, &str); 3] = [
    ("performance", "performance", "performance_row"),
    ("balanced", "balanced", "balanced_row"),
    ("power-saver", "power_saver", "power_saver_row"),
];

pub fn page() -> gtk::Widget {
    let builder = builder("power");
    follow_power_mode(&builder);
    follow_battery(&builder);
    match installed_settings("org.gnome.desktop.session") {
        Some(session) => bind_choices(
            &object(&builder, "blank_delay"),
            &session,
            "idle-delay",
            [60u32, 120, 180, 240, 300, 480, 600, 720, 900, 0]
                .map(|seconds| seconds.to_variant())
                .into(),
            Some(describe_seconds),
        ),
        None => object::<gtk::Widget>(&builder, "blank_group").set_visible(false),
    }
    match installed_settings("org.gnome.desktop.screensaver") {
        Some(screensaver) => {
            let delay: adw::ComboRow = object(&builder, "lock_delay");
            screensaver
                .bind(
                    "lock-enabled",
                    &object::<adw::SwitchRow>(&builder, "lock_enabled"),
                    "active",
                )
                .build();
            screensaver
                .bind("lock-enabled", &delay, "sensitive")
                .get()
                .build();
            bind_choices(
                &delay,
                &screensaver,
                "lock-delay",
                [0u32, 30, 60, 120, 180, 300, 1800, 3600]
                    .map(|seconds| seconds.to_variant())
                    .into(),
                Some(describe_seconds),
            );
        }
        None => object::<gtk::Widget>(&builder, "lock_group").set_visible(false),
    }
    object(&builder, "page")
}

fn follow_power_mode(builder: &gtk::Builder) {
    let group: adw::PreferencesGroup = object(builder, "mode_group");
    let modes: Vec<(&'static str, gtk::CheckButton, adw::ActionRow)> = MODES
        .iter()
        .map(|&(mode, button, row)| (mode, object(builder, button), object(builder, row)))
        .collect();
    glib::spawn_future_local(async move {
        let Ok(proxy) = gio::DBusProxy::for_bus_future(
            gio::BusType::System,
            gio::DBusProxyFlags::NONE,
            None,
            PROFILES,
            PROFILES_PATH,
            PROFILES,
        )
        .await
        else {
            return;
        };
        for (mode, button, _) in &modes {
            let (proxy, mode) = (proxy.clone(), *mode);
            button.connect_toggled(move |button| {
                if button.is_active() && active_mode(&proxy).as_deref() != Some(mode) {
                    set_mode(&proxy, mode);
                }
            });
        }
        follow(&proxy, move |proxy| {
            let offered: Vec<String> = proxy
                .cached_property("Profiles")
                .and_then(|profiles| profiles.get::<Vec<HashMap<String, glib::Variant>>>())
                .unwrap_or_default()
                .iter()
                .filter_map(|profile| profile.get("Profile")?.get())
                .collect();
            group.set_visible(proxy.name_owner().is_some() && !offered.is_empty());
            let active = active_mode(proxy);
            for (mode, button, row) in &modes {
                row.set_visible(offered.iter().any(|offered| offered == mode));
                if active.as_deref() == Some(*mode) && !button.is_active() {
                    button.set_active(true);
                }
            }
        });
    });
}

fn active_mode(proxy: &gio::DBusProxy) -> Option<String> {
    proxy.cached_property("ActiveProfile")?.get()
}

fn set_mode(proxy: &gio::DBusProxy, mode: &'static str) {
    let connection = proxy.connection();
    glib::spawn_future_local(async move {
        let set = connection
            .call_future(
                Some(PROFILES),
                PROFILES_PATH,
                "org.freedesktop.DBus.Properties",
                "Set",
                Some(&(PROFILES, "ActiveProfile", mode.to_variant()).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await;
        if let Err(error) = set {
            glib::g_warning!(LOG_DOMAIN, "the power mode was not set to {mode}: {error}");
        }
    });
}

fn follow_battery(builder: &gtk::Builder) {
    let Some(interface) = installed_settings("org.gnome.desktop.interface") else {
        return;
    };
    interface
        .bind(
            "show-battery-percentage",
            &object::<adw::SwitchRow>(builder, "battery_percentage"),
            "active",
        )
        .build();
    let group: adw::PreferencesGroup = object(builder, "battery_group");
    glib::spawn_future_local(async move {
        let Ok(proxy) = gio::DBusProxy::for_bus_future(
            gio::BusType::System,
            gio::DBusProxyFlags::DO_NOT_AUTO_START,
            None,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower/devices/DisplayDevice",
            "org.freedesktop.UPower.Device",
        )
        .await
        else {
            return;
        };
        follow(&proxy, move |proxy| {
            let present = proxy
                .cached_property("IsPresent")
                .and_then(|present| present.get())
                .unwrap_or(false);
            group.set_visible(proxy.name_owner().is_some() && present);
        });
    });
}

fn follow(proxy: &gio::DBusProxy, show: impl Fn(&gio::DBusProxy) + 'static) {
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
