//! The battery's level from `UPower`, for the corner of the lock and login
//! screens, on machines that have one.

use std::{cell::RefCell, rc::Rc};

use gio::prelude::*;

#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    pub percentage: f64,
    pub icon: String,
}

pub(crate) struct Battery {
    device: Rc<RefCell<Option<gio::DBusProxy>>>,
    finding: glib::JoinHandle<()>,
}

impl Battery {
    pub(crate) fn follow(changed: impl Fn(Option<Level>) + 'static) -> Self {
        let device = Rc::new(RefCell::new(None));
        let found = Rc::downgrade(&device);
        let finding = glib::spawn_future_local(async move {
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
            let Some(device) = found.upgrade() else {
                return;
            };
            changed(level(&proxy));
            proxy.connect_local("g-properties-changed", false, move |values| {
                if let Ok(proxy) = values[0].get::<gio::DBusProxy>() {
                    changed(level(&proxy));
                }
                None
            });
            device.replace(Some(proxy));
        });
        Self { device, finding }
    }
}

impl Drop for Battery {
    fn drop(&mut self) {
        self.finding.abort();
        self.device.take();
    }
}

fn level(device: &gio::DBusProxy) -> Option<Level> {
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
