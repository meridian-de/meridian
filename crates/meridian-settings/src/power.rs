//! The power mode power-profiles-daemon keeps, the battery's percentage in
//! the top bar while `UPower` tells of a battery, when the computer suspends,
//! when the screen blanks and what the power button does.

use std::collections::HashMap;

use adw::prelude::*;
use meridian_i18n::gettext;

use crate::rows::{bind_choices, builder, describe_seconds, follow, installed_settings, object};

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
    match installed_settings("org.meridian.behaviour") {
        Some(behaviour) => {
            for (key, row) in [
                ("idle-suspend-on-battery", "suspend_on_battery"),
                ("idle-suspend-plugged-in", "suspend_plugged_in"),
            ] {
                bind_choices(
                    &object(&builder, row),
                    &behaviour,
                    key,
                    [300u32, 600, 900, 1200, 1800, 2700, 3600, 0]
                        .map(|seconds| seconds.to_variant())
                        .into(),
                    Some(describe_seconds),
                );
            }
            follow_power_button(&builder, behaviour);
        }
        None => object::<gtk::Widget>(&builder, "suspend_group").set_visible(false),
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
            tracing::warn!("the power mode was not set to {mode}: {error}");
        }
    });
}

fn follow_power_button(builder: &gtk::Builder, behaviour: gio::Settings) {
    let group: gtk::Widget = object(builder, "button_group");
    let row: adw::ComboRow = object(builder, "power_button");
    glib::spawn_future_local(async move {
        let mut actions = vec!["power-off", "suspend"];
        if can_hibernate().await {
            actions.push("hibernate");
        } else {
            row.model()
                .and_downcast::<gtk::StringList>()
                .expect("a combo row of strings")
                .remove(2);
        }
        bind_choices(
            &row,
            &behaviour,
            "power-button",
            actions.iter().map(ToVariant::to_variant).collect(),
            Some(|_| gettext("Hibernate")),
        );
        group.set_visible(true);
    });
}

async fn can_hibernate() -> bool {
    let Ok(bus) = gio::bus_get_future(gio::BusType::System).await else {
        return false;
    };
    bus.call_future(
        Some("org.freedesktop.login1"),
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
        "CanHibernate",
        None,
        glib::VariantTy::new("(s)").ok(),
        gio::DBusCallFlags::NONE,
        -1,
    )
    .await
    .ok()
    .and_then(|reply| reply.get::<(String,)>())
    .is_some_and(|(answer,)| answer == "yes" || answer == "challenge")
}

fn follow_battery(builder: &gtk::Builder) {
    let group: gtk::Widget = object(builder, "battery_group");
    match installed_settings("org.gnome.desktop.interface") {
        Some(interface) => interface
            .bind(
                "show-battery-percentage",
                &object::<adw::SwitchRow>(builder, "battery_percentage"),
                "active",
            )
            .build(),
        None => group.set_sensitive(false),
    }
    let suspend: gtk::Widget = object(builder, "suspend_on_battery");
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
            let shown = proxy.name_owner().is_some() && present;
            group.set_visible(shown);
            suspend.set_visible(shown);
        });
    });
}
