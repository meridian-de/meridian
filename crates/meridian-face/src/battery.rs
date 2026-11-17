//! The battery's level from `UPower`, for the corner of the lock and login
//! screens, on machines that have one: colored as the desktop's is, by
//! whether it charges, Power Saver and the levels it is low and critical
//! at.

use std::pin::pin;

use futures_util::{StreamExt, stream};
use meridian_config::{Store, groups::Power};
use meridian_loop::bus::{self, Properties};
use meridian_toolkit::{Charge, Tint};

/// `UPower`'s states of a battery: charging, then full, and kept from
/// charging while plugged in, as by a limit to its charge.
const CHARGING: u32 = 1;
const FULLY_CHARGED: u32 = 4;
const PENDING_CHARGE: u32 = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    pub percentage: f64,
    pub charge: Charge,
}

pub(crate) struct Battery {
    following: glib::JoinHandle<()>,
}

impl Battery {
    pub(crate) fn follow(changed: impl Fn(Option<Level>) + 'static) -> Self {
        let following = glib::spawn_future_local(async move {
            if let Err(error) = follow(changed).await {
                tracing::debug!("the battery is not followed: {error}");
            }
        });
        Self { following }
    }
}

impl Drop for Battery {
    fn drop(&mut self) {
        self.following.abort();
    }
}

async fn follow(changed: impl Fn(Option<Level>)) -> zbus::Result<()> {
    enum Told {
        Device(Properties),
        Profiles(Properties),
    }
    let bus = bus::system().await?;
    let device = bus::watch_properties(
        &bus,
        (
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower/devices/DisplayDevice",
            "org.freedesktop.UPower.Device",
        ),
        false,
    )
    .await?;
    let profiles = bus::watch_properties(
        &bus,
        (
            "org.freedesktop.UPower.PowerProfiles",
            "/org/freedesktop/UPower/PowerProfiles",
            "org.freedesktop.UPower.PowerProfiles",
        ),
        false,
    )
    .await
    .inspect_err(|error| tracing::debug!("Power Saver is not followed: {error}"))
    .ok();
    let (mut device, mut profiles) = (pin!(device), profiles.map(Box::pin));
    let mut device_now = device.next().await.unwrap_or_default();
    let mut profiles_now = match &mut profiles {
        Some(profiles) => profiles.next().await.unwrap_or_default(),
        None => Properties::new(),
    };
    changed(level(&device_now, &profiles_now));
    let mut told = stream::select(
        device.map(Told::Device),
        stream::iter(profiles).flatten().map(Told::Profiles),
    );
    while let Some(told) = told.next().await {
        match told {
            Told::Device(device) => device_now = device,
            Told::Profiles(profiles) => profiles_now = profiles,
        }
        changed(level(&device_now, &profiles_now));
    }
    Ok(())
}

fn level(device: &Properties, profiles: &Properties) -> Option<Level> {
    if !bus::get::<bool>(device, "IsPresent")? {
        return None;
    }
    let percentage: f64 = bus::get(device, "Percentage")?;
    let state: u32 = bus::get(device, "State").unwrap_or_default();
    let saving =
        bus::get::<String>(profiles, "ActiveProfile").is_some_and(|active| active == "power-saver");
    let power = Store::desktop().get::<Power>();
    Some(Level {
        percentage,
        charge: Charge {
            level: (percentage / 100.0) as f32,
            charging: state == CHARGING,
            tint: Tint::of(
                percentage,
                matches!(state, CHARGING | FULLY_CHARGED | PENDING_CHARGE),
                saving,
                f64::from(power.low_battery_level),
                f64::from(power.critical_battery_level),
            ),
            written: false,
        },
    })
}
