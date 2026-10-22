//! The desktop's sounds, which meridian-daemon plays as asked; and the
//! charger, the network and drives, followed for the sounds of their
//! coming and going. The battery running low is told of with its sound by
//! `low_battery`.

use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
};

use gio::prelude::*;

use crate::control_center::bus;

const DAEMON: &str = "org.meridian.Daemon";
const AUDIO_PATH: &str = "/org/meridian/Audio";
const AUDIO: &str = "org.meridian.Audio";
const UPOWER: &str = "org.freedesktop.UPower";
const NETWORK_MANAGER: &str = "org.freedesktop.NetworkManager";

const NM_ASLEEP: u32 = 10;
const NM_DISCONNECTED: u32 = 20;
const NM_CONNECTED_LOCAL: u32 = 50;

/// Plays the theme's sound named `name`.
pub fn play(name: &str) {
    ask("Play", name.to_owned());
}

/// Plays `file`.
pub fn play_file(file: &Path) {
    ask("PlayFile", file.to_string_lossy().into_owned());
}

fn ask(method: &'static str, argument: String) {
    glib::spawn_future_local(async move {
        let asked = async {
            gio::bus_get_future(gio::BusType::Session)
                .await?
                .call_future(
                    Some(DAEMON),
                    AUDIO_PATH,
                    AUDIO,
                    method,
                    Some(&(argument.as_str(),).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
        };
        if let Err(error) = asked.await {
            tracing::debug!("{argument} not played: {error}");
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Network {
    Up,
    Down,
    Asleep,
}

fn network_of(state: u32) -> Option<Network> {
    match state {
        NM_CONNECTED_LOCAL.. => Some(Network::Up),
        NM_DISCONNECTED => Some(Network::Down),
        NM_ASLEEP => Some(Network::Asleep),
        _ => None,
    }
}

/// The sound of the network going from `before` to `now`: none on the way
/// to sleep and back, so that a computer waking does not announce its
/// network, nor while it only reconnects.
fn network_sound(before: Option<Network>, now: Network) -> Option<&'static str> {
    match (before?, now) {
        (Network::Up, Network::Down) => Some("network-connectivity-lost"),
        (Network::Down, Network::Up) => Some("network-connectivity-established"),
        _ => None,
    }
}

type Heard = fn(&Changes, Option<&gio::DBusProxy>);

/// The charger, the network and drives, followed until dropped.
pub struct Changes {
    on_battery: Cell<Option<bool>>,
    network: Cell<Option<Network>>,
    proxies: RefCell<Vec<gio::DBusProxy>>,
    drives: (gio::VolumeMonitor, Vec<glib::SignalHandlerId>),
    starting: RefCell<Vec<glib::JoinHandle<()>>>,
}

impl Changes {
    pub fn follow() -> Rc<Self> {
        let monitor = gio::VolumeMonitor::get();
        let removable = |drive: &gio::Drive| drive.is_removable() || drive.can_eject();
        let handlers = vec![
            monitor.connect_drive_connected(move |_, drive| {
                if removable(drive) {
                    play("device-added");
                }
            }),
            monitor.connect_drive_disconnected(move |_, drive| {
                if removable(drive) {
                    play("device-removed");
                }
            }),
        ];
        let changes = Rc::new(Self {
            on_battery: Cell::default(),
            network: Cell::default(),
            proxies: RefCell::default(),
            drives: (monitor, handlers),
            starting: RefCell::default(),
        });
        let wanted: [(&str, &str, &str, Heard); 2] = [
            (UPOWER, "/org/freedesktop/UPower", UPOWER, Self::charger),
            (
                NETWORK_MANAGER,
                "/org/freedesktop/NetworkManager",
                NETWORK_MANAGER,
                Self::network,
            ),
        ];
        let tasks = wanted
            .into_iter()
            .map(|(name, path, interface, heard)| {
                let weak = Rc::downgrade(&changes);
                glib::spawn_future_local(async move {
                    let proxy =
                        bus::proxy(gio::BusType::System, name, path, interface, false).await;
                    let (Some(proxy), Some(changes)) = (proxy, weak.upgrade()) else {
                        return;
                    };
                    let (weak, followed) = (Rc::downgrade(&changes), proxy.clone());
                    bus::follow(&proxy, move || {
                        if let Some(changes) = weak.upgrade() {
                            heard(&changes, Some(&followed));
                        }
                    });
                    heard(&changes, Some(&proxy));
                    changes.proxies.borrow_mut().push(proxy);
                })
            })
            .collect();
        changes.starting.replace(tasks);
        changes
    }

    fn charger(&self, upower: Option<&gio::DBusProxy>) {
        let now = bus::owned(upower)
            .then(|| bus::cached::<bool>(upower, "OnBattery"))
            .flatten();
        if let (Some(before), Some(now)) = (self.on_battery.get(), now)
            && before != now
        {
            play(if now { "power-unplug" } else { "power-plug" });
        }
        self.on_battery.set(now);
    }

    fn network(&self, manager: Option<&gio::DBusProxy>) {
        if !bus::owned(manager) {
            self.network.set(None);
            return;
        }
        let Some(now) = bus::cached::<u32>(manager, "State").and_then(network_of) else {
            return;
        };
        if let Some(sound) = network_sound(self.network.get(), now) {
            play(sound);
        }
        self.network.set(Some(now));
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        for task in self.starting.take() {
            task.abort();
        }
        let (monitor, handlers) = &mut self.drives;
        for handler in handlers.drain(..) {
            monitor.disconnect(handler);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_network_is_heard_going_and_coming_but_not_through_sleep() {
        let sounds = |states: &[u32]| {
            let mut before = None;
            let mut heard = Vec::new();
            for &state in states {
                if let Some(now) = network_of(state) {
                    heard.extend(network_sound(before, now));
                    before = Some(now);
                }
            }
            heard
        };
        assert_eq!(
            sounds(&[70, 30, 20, 40, 70]),
            [
                "network-connectivity-lost",
                "network-connectivity-established"
            ]
        );
        assert!(sounds(&[70, 30, 10, 40, 70]).is_empty());
        assert!(sounds(&[70, 40, 70]).is_empty());
        assert!(sounds(&[20]).is_empty());
    }
}
