//! Reading and calling the services the Control Center shows, over D-Bus,
//! without waiting on them.

use gio::prelude::*;

/// A proxy for `interface` at `path` of `name`, made in the background,
/// which starts the service when `start` and it can be started; none when
/// there is no bus to ask.
pub async fn proxy(
    bus: gio::BusType,
    name: &str,
    path: &str,
    interface: &str,
    start: bool,
) -> Option<gio::DBusProxy> {
    gio::DBusProxy::for_bus_future(
        bus,
        if start {
            gio::DBusProxyFlags::NONE
        } else {
            gio::DBusProxyFlags::DO_NOT_AUTO_START
        },
        None,
        name,
        path,
        interface,
    )
    .await
    .ok()
}

/// Whether the service behind `proxy` is there.
pub fn owned(proxy: Option<&gio::DBusProxy>) -> bool {
    proxy.is_some_and(|proxy| proxy.name_owner().is_some())
}

pub fn cached<T: glib::variant::FromVariant>(
    proxy: Option<&gio::DBusProxy>,
    name: &str,
) -> Option<T> {
    proxy?.cached_property(name)?.get()
}

pub fn flag(proxy: Option<&gio::DBusProxy>, name: &str) -> bool {
    cached(proxy, name).unwrap_or(false)
}

pub fn level(proxy: Option<&gio::DBusProxy>, name: &str) -> f64 {
    cached(proxy, name).unwrap_or(0.0)
}

/// Calls `method`, telling of it only when it fails.
pub fn call(proxy: &gio::DBusProxy, method: &str, parameters: Option<glib::Variant>) {
    let (proxy, method) = (proxy.clone(), method.to_owned());
    glib::spawn_future_local(async move {
        if let Err(error) = proxy
            .call_future(&method, parameters.as_ref(), gio::DBusCallFlags::NONE, -1)
            .await
        {
            glib::g_warning!(
                crate::LOG_DOMAIN,
                "{} {method} failed: {error}",
                proxy.interface_name()
            );
        }
    });
}

/// Sets a property of the object behind `proxy`.
pub fn set_property(proxy: &gio::DBusProxy, name: &str, value: glib::Variant) {
    let (proxy, name) = (proxy.clone(), name.to_owned());
    glib::spawn_future_local(async move {
        let set = proxy
            .connection()
            .call_future(
                proxy.name().as_deref(),
                &proxy.object_path(),
                "org.freedesktop.DBus.Properties",
                "Set",
                Some(&(proxy.interface_name().as_str(), name.as_str(), value).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await;
        if let Err(error) = set {
            glib::g_warning!(crate::LOG_DOMAIN, "{name} was not set: {error}");
        }
    });
}

/// Runs `changed` whenever the proxy's properties change, or the service
/// comes or goes.
pub fn follow(proxy: &gio::DBusProxy, changed: impl Fn() + Clone + 'static) {
    let properties = changed.clone();
    proxy.connect_local("g-properties-changed", false, move |_| {
        properties();
        None
    });
    proxy.connect_notify_local(Some("g-name-owner"), move |_, _| changed());
}
