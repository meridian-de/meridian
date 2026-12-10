//! The desktop's sounds, which meridian-daemon plays as asked; and the
//! charger, the network and drives, followed for the sounds of their
//! coming and going. The battery running low is told of with its sound by
//! `low_battery`.

use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
};

use crate::{
    control_center::bus,
    drives::{self, Drives},
};

use meridian_services::{nm::SERVICE as NETWORK_MANAGER, upower::SERVICE as UPOWER};

const DAEMON: &str = "org.meridian.Daemon";
const AUDIO_PATH: &str = "/org/meridian/Audio";
const AUDIO: &str = "org.meridian.Audio";

const NM_ASLEEP: u32 = 10;
const NM_DISCONNECTED: u32 = 20;
const NM_CONNECTED_LOCAL: u32 = 50;
// Matches POSIX NAME_MAX so theme sound names stay single path entries.
const MAX_NAME_BYTES: usize = 255;

/// Whether `name` is a single safe theme sound name.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
}

/// Plays the theme's sound named `name`.
pub fn play(name: &str) {
    if !is_valid_name(name) {
        tracing::debug!("dropped invalid sound name: {name}");
        return;
    }
    ask("Play", name.to_owned());
}

/// Plays `file`.
pub fn play_file(file: &Path) {
    ask("PlayFile", file.to_string_lossy().into_owned());
}

fn ask(method: &'static str, argument: String) {
    meridian_loop::spawn(async move {
        let asked = async {
            meridian_loop::bus::session()
                .await?
                .call_method(
                    Some(DAEMON),
                    AUDIO_PATH,
                    Some(AUDIO),
                    method,
                    &(argument.as_str(),),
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

type Heard = fn(&Changes, &bus::Watched);

/// The charger, the network and drives, followed until dropped.
pub struct Changes {
    on_battery: Cell<Option<bool>>,
    network: Cell<Option<Network>>,
    watched: RefCell<Vec<bus::Watched>>,
    drives: (Rc<Drives>, u64),
    starting: RefCell<Vec<meridian_loop::Task>>,
}

impl Changes {
    pub fn follow(drives: &Rc<Drives>) -> Rc<Self> {
        let plugged = drives.connect(|before, now| {
            // Drives seen as UDisks2 comes and goes were neither plugged
            // in nor out.
            if before.is_empty() || now.is_empty() {
                return;
            }
            let (before, now) = (drives::removable(before), drives::removable(now));
            if now.iter().any(|drive| !before.contains(drive)) {
                play("device-added");
            }
            if before.iter().any(|drive| !now.contains(drive)) {
                play("device-removed");
            }
        });
        let changes = Rc::new(Self {
            on_battery: Cell::default(),
            network: Cell::default(),
            watched: RefCell::default(),
            drives: (Rc::clone(drives), plugged),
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
                meridian_loop::Task::start(async move {
                    let told = weak.clone();
                    let tell = move |watched: &bus::Watched| {
                        if let Some(changes) = told.upgrade() {
                            heard(&changes, watched);
                        }
                    };
                    let watched =
                        bus::watch(bus::Bus::System, (name, path, interface), false, tell).await;
                    let (Some(watched), Some(changes)) = (watched, weak.upgrade()) else {
                        return;
                    };
                    heard(&changes, &watched);
                    changes.watched.borrow_mut().push(watched);
                })
            })
            .collect();
        changes.starting.replace(tasks);
        changes
    }

    fn charger(&self, upower: &bus::Watched) {
        let upower = Some(upower);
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

    fn network(&self, manager: &bus::Watched) {
        let manager = Some(manager);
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
        let (drives, plugged) = &self.drives;
        drives.disconnect(*plugged);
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
        assert_eq!(sounds(&[70, 30, 10, 40, 70]), [""; 0]);
        assert_eq!(sounds(&[70, 40, 70]), [""; 0]);
        assert_eq!(sounds(&[20]), [""; 0]);
    }

    #[test]
    fn sound_name_validation_accepts_only_single_path_entries() {
        assert!(is_valid_name("message-new-instant"));
        assert!(is_valid_name(&"a".repeat(MAX_NAME_BYTES)));
        for rejected in [
            "",
            ".",
            "..",
            "../secret",
            "/etc/hostname",
            "a/b",
            "a\\b",
            "a\0b",
        ] {
            assert!(!is_valid_name(rejected), "should reject {rejected:?}");
        }
        assert!(!is_valid_name(&"a".repeat(MAX_NAME_BYTES + 1)));
    }
}
