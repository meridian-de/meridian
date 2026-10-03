//! The battery's level from `UPower`, for the corner of the lock and login
//! screens, on machines that have one.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;

pub struct Level {
    pub percentage: f64,
    pub icon: String,
}

pub struct Battery {
    device: RefCell<Option<gio::DBusProxy>>,
    finding: RefCell<Option<glib::JoinHandle<()>>>,
}

impl Battery {
    /// Follows the battery, calling `changed` as its level does.
    pub fn follow(changed: impl Fn() + Clone + 'static) -> Rc<Self> {
        let battery = Rc::new(Self {
            device: RefCell::default(),
            finding: RefCell::default(),
        });
        let weak = Rc::downgrade(&battery);
        let finding = glib::spawn_future_local(async move {
            let Ok(device) = gio::DBusProxy::for_bus_future(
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
            let Some(battery) = weak.upgrade() else {
                return;
            };
            let properties = changed.clone();
            device.connect_local("g-properties-changed", false, move |_| {
                properties();
                None
            });
            battery.device.replace(Some(device));
            changed();
        });
        battery.finding.replace(Some(finding));
        battery
    }

    /// The level, while there is a battery.
    pub fn level(&self) -> Option<Level> {
        let device = self.device.borrow();
        let device = device.as_ref()?;
        let cached = |name| device.cached_property(name);
        if !cached("IsPresent")?.get::<bool>()? {
            return None;
        }
        Some(Level {
            percentage: cached("Percentage")?.get()?,
            icon: cached("IconName")
                .and_then(|icon| icon.get::<String>())
                .filter(|icon| !icon.is_empty())
                .unwrap_or_else(|| "battery-symbolic".to_owned()),
        })
    }
}

impl Drop for Battery {
    fn drop(&mut self) {
        if let Some(finding) = self.finding.take() {
            finding.abort();
        }
    }
}
