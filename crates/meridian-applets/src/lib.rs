//! Applets: what can be placed on the panel and in the dock, and where each
//! placed one is. The shell draws them and Settings arranges them, both
//! from what is kept here.

pub mod check;
pub mod folders;
pub mod program;
pub mod secrets;
pub mod settings;
pub mod sources;

use std::{collections::HashMap, hash::BuildHasher};

use gio::prelude::*;
use glib::Variant;
use meridian_i18n::gettext;

pub const PANEL_SCHEMA: &str = "org.meridian.panel";
pub const DOCK_SCHEMA: &str = "org.meridian.dock";
/// The dock's applets, in order, each in its lane: everything on it.
pub const DOCK_APPLETS: &str = "applets";
/// The panel's layouts, by display.
pub const LAYOUTS: &str = "layouts";
/// The layout of every display without one of its own.
pub const EVERY_DISPLAY: &str = "";

/// A third of the panel or the dock: its start, its middle or its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    Start,
    Center,
    End,
}

impl Lane {
    pub const ALL: [Self; 3] = [Self::Start, Self::Center, Self::End];

    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Center => "center",
            Self::End => "end",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|lane| lane.name() == name)
    }

    /// Where it is in [`Lane::ALL`].
    pub fn index(self) -> usize {
        self as usize
    }
}

/// An applet placed in a lane. One kind can be placed more than once, each
/// an instance with settings of its own: "clock", then "clock#2".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub lane: Lane,
    pub instance: String,
}

impl Placement {
    pub fn new(lane: Lane, instance: &str) -> Self {
        Self {
            lane,
            instance: instance.to_owned(),
        }
    }

    pub fn kind(&self) -> &str {
        kind(&self.instance)
    }
}

/// The kind of applet `instance` is an instance of.
pub fn kind(instance: &str) -> &str {
    instance.split_once('#').map_or(instance, |(kind, _)| kind)
}

/// A name for another instance of `kind` that none of `taken` has.
pub fn new_instance<'a>(kind: &str, taken: impl IntoIterator<Item = &'a str>) -> String {
    let taken: Vec<&str> = taken.into_iter().collect();
    // One of as many names as are taken, and one more, is free.
    std::iter::once(kind.to_owned())
        .chain((2..=taken.len() + 1).map(|number| format!("{kind}#{number}")))
        .find(|name| !taken.contains(&name.as_str()))
        .unwrap_or_else(|| kind.to_owned())
}

/// The layouts in `value`, an `a{sa(ss)}`, by display; placements in a lane
/// that is not one left out.
pub fn layouts_from(value: &Variant) -> HashMap<String, Vec<Placement>> {
    value
        .get::<HashMap<String, Vec<(String, String)>>>()
        .unwrap_or_default()
        .into_iter()
        .map(|(display, placements)| {
            let placements = placements
                .into_iter()
                .filter_map(|(lane, instance)| {
                    Lane::from_name(&lane).map(|lane| Placement { lane, instance })
                })
                .collect();
            (display, placements)
        })
        .collect()
}

pub fn layouts_to<S: BuildHasher>(layouts: &HashMap<String, Vec<Placement>, S>) -> Variant {
    layouts
        .iter()
        .map(|(display, placements)| {
            let placements: Vec<(String, String)> = placements
                .iter()
                .map(|placement| (placement.lane.name().to_owned(), placement.instance.clone()))
                .collect();
            (display.clone(), placements)
        })
        .collect::<HashMap<_, _>>()
        .to_variant()
}

/// The panel's layouts, by display, as the user set them or as they are
/// on this device.
pub fn layouts(panel: &gio::Settings) -> HashMap<String, Vec<Placement>> {
    layouts_from(&meridian_device::value(panel, LAYOUTS))
}

/// The dock's applets, lane by lane, as the user set them or as they are
/// on this device.
pub fn dock_layout(dock: &gio::Settings) -> Vec<Placement> {
    let mut placements: Vec<Placement> = meridian_device::value(dock, DOCK_APPLETS)
        .get::<Vec<(String, String)>>()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(lane, instance)| {
            Lane::from_name(&lane).map(|lane| Placement { lane, instance })
        })
        .collect();
    placements.sort_by_key(|placement| placement.lane.index());
    placements
}

/// The dock's applets, lane by lane.
pub fn dock_applets(dock: &gio::Settings) -> Vec<String> {
    dock_layout(dock)
        .into_iter()
        .map(|placement| placement.instance)
        .collect()
}

/// Keeps `placements` as the dock's applets.
pub fn set_dock_layout(dock: &gio::Settings, placements: &[Placement]) {
    if let Err(error) = dock.set_value(DOCK_APPLETS, &dock_layout_to(placements)) {
        tracing::warn!("keeping the dock's applets: {error}");
    }
}

/// `placements` as an `a(ss)`.
pub fn dock_layout_to(placements: &[Placement]) -> Variant {
    placements
        .iter()
        .map(|placement| (placement.lane.name().to_owned(), placement.instance.clone()))
        .collect::<Vec<_>>()
        .to_variant()
}

/// The layout of the display plugged in at `connector`: its own, or else
/// that of every display.
pub fn layout(settings: &gio::Settings, connector: &str) -> Vec<Placement> {
    let mut layouts = layouts(settings);
    layouts
        .remove(connector)
        .or_else(|| layouts.remove(EVERY_DISPLAY))
        .unwrap_or_default()
}

/// The layout of every display out of the box on this device, or as the
/// schema has it where `panel` is not installed.
pub fn default_layout(panel: Option<&gio::Settings>) -> Vec<Placement> {
    if let Some(panel) = panel {
        return layouts_from(&meridian_device::default_on(
            panel,
            LAYOUTS,
            meridian_device::Device::current(),
        ))
        .remove(EVERY_DISPLAY)
        .unwrap_or_default();
    }
    [
        (Lane::Start, "search"),
        (Lane::Start, "workspaces"),
        (Lane::Start, "window"),
        (Lane::Center, "clock"),
        (Lane::Center, "privacy"),
        (Lane::End, "tray"),
        (Lane::End, "keyboard-layout"),
        (Lane::End, "control-center"),
    ]
    .into_iter()
    .map(|(lane, instance)| Placement::new(lane, instance))
    .collect()
}

/// The dock's applets out of the box, in its middle, as the schema has
/// them.
pub const DEFAULT_DOCK_APPLETS: [&str; 8] = [
    "show-apps",
    "apps",
    "separator",
    "minimized",
    "separator#2",
    "folders",
    "drives",
    "trash",
];

/// Keeps `placements` as the layout of the display at `connector`, or of
/// every display for [`EVERY_DISPLAY`].
pub fn set_layout(settings: &gio::Settings, connector: &str, placements: Vec<Placement>) {
    let mut layouts = layouts(settings);
    layouts.insert(connector.to_owned(), placements);
    if let Err(error) = settings.set_value(LAYOUTS, &layouts_to(&layouts)) {
        tracing::warn!("keeping the panel layout of {connector:?}: {error}");
    }
}

/// Whether an instance that `picked` says of is placed: on the panel of any
/// display, or in the dock.
pub fn placed_anywhere(
    panel: &gio::Settings,
    dock: Option<&gio::Settings>,
    picked: impl Fn(&str) -> bool,
) -> bool {
    layouts(panel)
        .values()
        .flatten()
        .any(|placement| picked(&placement.instance))
        || dock.is_some_and(|dock| dock_applets(dock).iter().any(|instance| picked(instance)))
}

/// Every instance placed: on the panel of each display, then in the dock.
pub fn instances_anywhere(panel: &gio::Settings, dock: Option<&gio::Settings>) -> Vec<String> {
    let mut instances: Vec<String> = layouts(panel)
        .into_values()
        .flatten()
        .map(|placement| placement.instance)
        .collect();
    if let Some(dock) = dock {
        instances.extend(dock_applets(dock));
    }
    instances
}

/// Takes every instance of `kind` off the panel of each display and out of
/// the dock, and returns them.
pub fn take_off_everywhere(
    panel: &gio::Settings,
    dock: Option<&gio::Settings>,
    kind_of: &str,
) -> Vec<String> {
    let mut taken = Vec::new();
    let mut layouts = layouts(panel);
    for placements in layouts.values_mut() {
        placements.retain(|placement| {
            let keep = placement.kind() != kind_of;
            if !keep {
                taken.push(placement.instance.clone());
            }
            keep
        });
    }
    // Left as it is, a layout this device gives keeps following it.
    if !taken.is_empty()
        && let Err(error) = panel.set_value(LAYOUTS, &layouts_to(&layouts))
    {
        tracing::warn!("keeping the panel layouts: {error}");
    }
    if let Some(dock) = dock {
        let (gone, kept): (Vec<Placement>, Vec<Placement>) = dock_layout(dock)
            .into_iter()
            .partition(|placement| placement.kind() == kind_of);
        if !gone.is_empty() {
            set_dock_layout(dock, &kept);
        }
        taken.extend(gone.into_iter().map(|placement| placement.instance));
    }
    taken.sort();
    taken.dedup();
    taken
}

/// Where an applet can be placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Panel,
    Dock,
}

/// An applet that comes with the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltIn {
    pub id: &'static str,
    pub icon: &'static str,
    pub places: &'static [Place],
    /// Placed once at most, on one display: there is one of it to show.
    pub once: bool,
}

pub const BUILT_INS: &[BuiltIn] = &[
    BuiltIn {
        id: "search",
        icon: "system-search-symbolic",
        places: &[Place::Panel],
        once: false,
    },
    BuiltIn {
        id: "workspaces",
        icon: "view-grid-symbolic",
        places: &[Place::Panel],
        once: false,
    },
    BuiltIn {
        id: "workspace-dots",
        icon: "view-grid-symbolic",
        places: &[Place::Panel],
        once: false,
    },
    BuiltIn {
        id: "window",
        icon: "focus-windows-symbolic",
        places: &[Place::Panel],
        once: false,
    },
    BuiltIn {
        id: "clock",
        icon: "preferences-system-time-symbolic",
        places: &[Place::Panel],
        once: false,
    },
    BuiltIn {
        id: "privacy",
        icon: "security-high-symbolic",
        places: &[Place::Panel],
        once: false,
    },
    BuiltIn {
        id: "tray",
        icon: "view-more-horizontal-symbolic",
        places: &[Place::Panel],
        once: true,
    },
    BuiltIn {
        id: "keyboard-layout",
        icon: "input-keyboard-symbolic",
        places: &[Place::Panel],
        once: false,
    },
    BuiltIn {
        id: "on-screen-keyboard",
        icon: "input-keyboard-symbolic",
        places: &[Place::Panel],
        once: true,
    },
    BuiltIn {
        id: "control-center",
        icon: "emblem-system-symbolic",
        places: &[Place::Panel],
        once: true,
    },
    BuiltIn {
        id: "show-apps",
        icon: "view-app-grid-symbolic",
        places: &[Place::Dock],
        once: true,
    },
    BuiltIn {
        id: "apps",
        icon: "view-pin-symbolic",
        places: &[Place::Dock],
        once: true,
    },
    BuiltIn {
        id: "separator",
        icon: "view-dual-symbolic",
        places: &[Place::Dock],
        once: false,
    },
    BuiltIn {
        id: "space",
        icon: "format-indent-more-symbolic",
        places: &[Place::Panel, Place::Dock],
        once: false,
    },
    BuiltIn {
        id: "minimized",
        icon: "window-minimize-symbolic",
        places: &[Place::Dock],
        once: true,
    },
    BuiltIn {
        id: "folders",
        icon: "folder-symbolic",
        places: &[Place::Dock],
        once: true,
    },
    BuiltIn {
        id: "drives",
        icon: "drive-harddisk-symbolic",
        places: &[Place::Dock],
        once: true,
    },
    BuiltIn {
        id: "trash",
        icon: "user-trash-symbolic",
        places: &[Place::Dock],
        once: true,
    },
    BuiltIn {
        id: "system-monitor",
        icon: "system-monitor-symbolic",
        places: &[Place::Panel, Place::Dock],
        once: false,
    },
    BuiltIn {
        id: "now-playing",
        icon: "audio-x-generic-symbolic",
        places: &[Place::Panel, Place::Dock],
        once: true,
    },
    BuiltIn {
        id: "record",
        icon: "media-record-symbolic",
        places: &[Place::Panel],
        once: true,
    },
    BuiltIn {
        id: "clipboard",
        icon: "edit-paste-symbolic",
        places: &[Place::Panel],
        once: true,
    },
    BuiltIn {
        id: "keep-awake",
        icon: "preferences-desktop-screensaver-symbolic",
        places: &[Place::Panel],
        once: true,
    },
    BuiltIn {
        id: "do-not-disturb",
        icon: "notifications-disabled-symbolic",
        places: &[Place::Panel],
        once: true,
    },
];

impl BuiltIn {
    pub fn find(id: &str) -> Option<&'static Self> {
        BUILT_INS.iter().find(|built_in| built_in.id == id)
    }

    pub fn name(&self) -> String {
        match self.id {
            "search" => gettext("Search"),
            "workspaces" => gettext("Workspaces"),
            "workspace-dots" => gettext("Workspace Dots"),
            "window" => gettext("Focused Window"),
            "clock" => gettext("Clock"),
            "privacy" => gettext("Privacy Indicators"),
            "tray" => gettext("Tray"),
            "keyboard-layout" => gettext("Keyboard Layout"),
            "on-screen-keyboard" => gettext("On-Screen Keyboard"),
            "control-center" => gettext("Control Center"),
            "system-monitor" => gettext("System Monitor"),
            "now-playing" => gettext("Now Playing"),
            "record" => gettext("Record"),
            "clipboard" => gettext("Clipboard"),
            "keep-awake" => gettext("Keep Awake"),
            "do-not-disturb" => gettext("Do Not Disturb"),
            "show-apps" => gettext("Show Apps"),
            "apps" => gettext("Apps"),
            "separator" => gettext("Separator"),
            "space" => gettext("Space"),
            "minimized" => gettext("Minimized Windows"),
            "folders" => gettext("Folders"),
            "drives" => gettext("Drives"),
            "trash" => gettext("Trash"),
            id => id.to_owned(),
        }
    }

    pub fn description(&self) -> String {
        match self.id {
            "search" => gettext("A magnifier that opens Search"),
            "workspaces" => gettext("The shown workspace's apps, dots for the others"),
            "workspace-dots" => gettext("A dot for each workspace, which switches to it"),
            "window" => gettext("The focused window's app, and its menu"),
            "clock" => gettext("The time, and a calendar under it"),
            "privacy" => gettext("Shows while apps record, film or share the screen"),
            "tray" => gettext("The icons apps keep running in the background"),
            "keyboard-layout" => gettext("The layout in use, while there is more than one"),
            "on-screen-keyboard" => gettext("Brings the on-screen keyboard up and sends it down"),
            "control-center" => gettext("Quick settings, sound, brightness and power"),
            "system-monitor" => gettext("How busy the processor, memory and graphics are"),
            "now-playing" => gettext("The song playing, with its cover"),
            "record" => gettext("Records the screen, and the time while it does"),
            "clipboard" => gettext("What was copied, to paste again"),
            "keep-awake" => gettext("Keeps the screen from going dark"),
            "do-not-disturb" => gettext("Mutes notifications, and shows while they are"),
            "show-apps" => gettext("Every app, in pages of icons over the display"),
            "apps" => gettext("The apps pinned, then those with windows open"),
            "separator" => gettext("A line between what is on either side"),
            "space" => gettext("Keeps applets off a camera or a rounded corner"),
            "minimized" => gettext("A picture of each window minimized"),
            "folders" => gettext("Downloads and the folders added, each opening to what is newest"),
            "drives" => gettext("The drives plugged in, ejected from their menu"),
            "trash" => gettext("What was thrown away, to open or empty"),
            _ => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_instance_takes_the_first_free_number() {
        assert_eq!(new_instance("clock", []), "clock");
        assert_eq!(new_instance("clock", ["clock"]), "clock#2");
        assert_eq!(new_instance("clock", ["clock", "clock#3"]), "clock#2");
        assert_eq!(kind("clock#2"), "clock");
        assert_eq!(kind("someone/weather#2"), "someone/weather");
    }

    #[test]
    fn layouts_go_through_a_variant_and_back() {
        let layouts = HashMap::from([
            (
                EVERY_DISPLAY.to_owned(),
                vec![
                    Placement::new(Lane::Start, "search"),
                    Placement::new(Lane::End, "clock#2"),
                ],
            ),
            (
                "DP-1".to_owned(),
                vec![Placement::new(Lane::Center, "clock")],
            ),
        ]);
        assert_eq!(layouts_from(&layouts_to(&layouts)), layouts);
    }

    #[test]
    fn a_placement_in_no_known_lane_is_left_out() {
        let value = HashMap::from([(
            String::new(),
            vec![
                ("middle".to_owned(), "clock".to_owned()),
                ("end".to_owned(), "tray".to_owned()),
            ],
        )])
        .to_variant();
        assert_eq!(
            layouts_from(&value)[EVERY_DISPLAY],
            [Placement::new(Lane::End, "tray")]
        );
    }
}
