//! The controls on the card, each where the layout the user keeps puts
//! it: four columns, a control taking one to all of them and one or two
//! rows. A control whose service is missing takes no room, and the ones
//! after it close up. Tiles that are one button switch a setting; held
//! long or clicked with the secondary button, a control opens its page of
//! Settings.

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f, gettext_noop};
use meridian_toolkit::{
    Align, Paint, Sides, View, column, empty, grid, label, overlay, row, style::Style, symbol,
};

use super::{Event, Page, parts::SYMBOL};
use crate::{
    bar::{Bars, Message},
    control_center::{
        bus,
        layout::{self, COLUMNS, Size},
    },
};

const DEFAULT_LAYOUT: &[(&str, Size)] = &[
    ("network", Size::Medium),
    ("media", Size::Large),
    ("bluetooth", Size::Medium),
    ("do-not-disturb", Size::Medium),
    ("night-light", Size::Medium),
    ("dark-style", Size::Medium),
    ("keep-awake", Size::Small),
    ("power-mode", Size::Small),
    ("display", Size::Wide),
    ("sound", Size::Wide),
];
const BUTTON_SIZES: &[Size] = &[Size::Small, Size::Medium];
const TILE_SIZES: &[Size] = &[Size::Medium, Size::Small];
const SPACING: f32 = 12.0;
const TILE: f32 = 60.0;
const TILE_ICON: f32 = 40.0;
const TILE_ICON_INSET: f32 = (TILE - TILE_ICON) / 2.0;
const TILE_SIDES: Sides = Sides {
    top: 0.0,
    right: 14.0,
    bottom: 0.0,
    left: 10.0,
};
const TILE_SPACING: f32 = 10.0;
const OPENER_SIDES: Sides = Sides {
    top: 0.0,
    right: 14.0,
    bottom: 0.0,
    left: 8.0,
};
const TITLE_FONT: &str = "Adwaita Sans Bold 11";
const SUBTITLE_FONT: &str = "Adwaita Sans 9.17";
const SUBTITLE_OPACITY: f32 = 0.7;

const PROFILES: &[(&str, &str, &str)] = &[
    (
        "power-saver",
        gettext_noop("Power Saver"),
        "power-profile-power-saver-symbolic",
    ),
    (
        "balanced",
        gettext_noop("Balanced"),
        "power-profile-balanced-symbolic",
    ),
    (
        "performance",
        gettext_noop("Performance"),
        "power-profile-performance-symbolic",
    ),
];
const POWER_MODE_ICON: &str = "power-profile-balanced-symbolic";

pub(super) struct Control {
    pub(super) id: &'static str,
    title: &'static str,
    pub(super) icon: &'static str,
    pub(super) sizes: &'static [Size],
    settings_page: Option<&'static str>,
}

impl Control {
    pub(super) fn title(&self) -> String {
        gettext(self.title)
    }

    fn size_for(&self, kept: Size) -> Size {
        if self.sizes.contains(&kept) {
            kept
        } else {
            self.sizes[0]
        }
    }
}

pub(super) const CONTROLS: &[Control] = &[
    Control {
        id: "media",
        title: gettext_noop("Media"),
        icon: "audio-x-generic-symbolic",
        sizes: &[Size::Large, Size::Wide],
        settings_page: None,
    },
    Control {
        id: "network",
        title: gettext_noop("Wi-Fi"),
        icon: "network-wireless-symbolic",
        sizes: TILE_SIZES,
        settings_page: Some("wifi"),
    },
    Control {
        id: "bluetooth",
        title: gettext_noop("Bluetooth"),
        icon: "bluetooth-active-symbolic",
        sizes: TILE_SIZES,
        settings_page: Some("bluetooth"),
    },
    Control {
        id: "dark-style",
        title: gettext_noop("Dark Style"),
        icon: "weather-clear-night-symbolic",
        sizes: BUTTON_SIZES,
        settings_page: Some("appearance"),
    },
    Control {
        id: "keep-awake",
        title: gettext_noop("Keep the Screen On"),
        icon: "preferences-desktop-screensaver-symbolic",
        sizes: BUTTON_SIZES,
        settings_page: Some("power"),
    },
    Control {
        id: "power-mode",
        title: gettext_noop("Power Mode"),
        icon: POWER_MODE_ICON,
        sizes: BUTTON_SIZES,
        settings_page: Some("power"),
    },
    Control {
        id: "do-not-disturb",
        title: gettext_noop("Do Not Disturb"),
        icon: "notifications-disabled-symbolic",
        sizes: BUTTON_SIZES,
        settings_page: Some("notifications"),
    },
    Control {
        id: "night-light",
        title: gettext_noop("Night Light"),
        icon: "night-light-symbolic",
        sizes: BUTTON_SIZES,
        settings_page: Some("displays"),
    },
    Control {
        id: "glass",
        title: gettext_noop("Glass"),
        icon: "weather-fog-symbolic",
        sizes: BUTTON_SIZES,
        settings_page: Some("appearance"),
    },
    Control {
        id: "animations",
        title: gettext_noop("Animations"),
        icon: "view-reveal-symbolic",
        sizes: BUTTON_SIZES,
        settings_page: Some("appearance"),
    },
    Control {
        id: "performance-overlay",
        title: gettext_noop("Performance Overlay"),
        icon: "system-run-symbolic",
        sizes: BUTTON_SIZES,
        settings_page: Some("behaviour"),
    },
    Control {
        id: "rotation-lock",
        title: gettext_noop("Rotation Lock"),
        icon: "rotation-locked-symbolic",
        sizes: BUTTON_SIZES,
        settings_page: Some("behaviour"),
    },
    Control {
        id: "microphone",
        title: gettext_noop("Mute Microphone"),
        icon: "microphone-disabled-symbolic",
        sizes: BUTTON_SIZES,
        settings_page: Some("sound"),
    },
    Control {
        id: "hdr",
        title: gettext_noop("HDR"),
        icon: "video-display-symbolic",
        sizes: BUTTON_SIZES,
        settings_page: Some("displays"),
    },
    Control {
        id: "display",
        title: gettext_noop("Display"),
        icon: "display-brightness-symbolic",
        sizes: &[Size::Wide],
        settings_page: Some("displays"),
    },
    Control {
        id: "sound",
        title: gettext_noop("Sound"),
        icon: "audio-volume-high-symbolic",
        sizes: &[Size::Wide],
        settings_page: Some("sound"),
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Switched {
    Displays(&'static str),
    Appearance(&'static str),
    Interface(&'static str),
    Behaviour(&'static str),
}

impl Switched {
    fn of(id: &str) -> Option<Self> {
        Some(match id {
            "night-light" => Self::Displays("night-light"),
            "glass" => Self::Appearance("glass"),
            "animations" => Self::Interface("enable-animations"),
            "performance-overlay" => Self::Behaviour("performance-overlay"),
            "rotation-lock" => Self::Behaviour("rotation-locked"),
            _ => return None,
        })
    }
}

impl Bars {
    fn switch_settings(&self, switched: Switched) -> Option<(&gio::Settings, &'static str)> {
        let (settings, key) = match switched {
            Switched::Displays(key) => (self.center.settings.displays.as_ref(), key),
            Switched::Appearance(key) => (self.center.settings.appearance.as_ref(), key),
            Switched::Interface(key) => (self.interface.as_ref(), key),
            Switched::Behaviour(key) => (self.center.settings.behaviour.as_ref(), key),
        };
        settings
            .filter(|settings| crate::motion::has_key(settings, key))
            .map(|settings| (settings, key))
    }

    fn control_on(&self, id: &str) -> Option<bool> {
        let center = &self.center;
        let audio = center.services.audio.as_ref();
        match id {
            "dark-style" => self
                .interface
                .as_ref()
                .map(|interface| interface.string("color-scheme") == "prefer-dark"),
            "keep-awake" => self
                .shell
                .wayland
                .can_inhibit_idle()
                .then(|| self.shell.wayland.kept_awake()),
            "power-mode" => bus::owned(center.services.profiles.as_ref())
                .then(|| center.power_modes().1 != "balanced"),
            "do-not-disturb" => self.quiet(),
            "hdr" => {
                let capable = self.center.hdr.as_ref()?.capable();
                (!capable.is_empty()).then(|| capable.iter().any(|head| head.hdr))
            }
            "microphone" => {
                (bus::owned(audio) && bus::flag(audio, "Available") && bus::flag(audio, "HasInput"))
                    .then(|| bus::flag(audio, "InputMuted"))
            }
            _ => {
                let (settings, key) = self.switch_settings(Switched::of(id)?)?;
                Some(settings.boolean(key))
            }
        }
    }

    pub(super) fn shown_in(&self, layout: &[(String, Size)]) -> Vec<(&'static Control, Size)> {
        layout
            .iter()
            .filter_map(|(id, size)| {
                let control = CONTROLS.iter().find(|control| control.id == *id)?;
                self.control_view_shows(control.id)
                    .then(|| (control, control.size_for(*size)))
            })
            .collect()
    }

    pub(super) fn control_view_shows(&self, id: &str) -> bool {
        match id {
            "media" => true,
            "network" => self.center.network.shows(),
            "bluetooth" => self.center.bluetooth.shows(),
            "display" => self.display_shows(),
            "sound" => self.center.volume().is_some(),
            _ => self.control_on(id).is_some(),
        }
    }

    pub(super) fn controls_view(&self, style: &Style) -> Option<View<Message>> {
        let shown = self.shown_in(&self.layout_shown());
        let pills = self.edit_pills(style);
        if shown.is_empty() {
            return pills;
        }
        let sizes: Vec<Size> = shown.iter().map(|&(_, size)| size).collect();
        let (mut cells, dragged): (Vec<_>, Vec<_>) = shown
            .iter()
            .zip(layout::pack(&sizes))
            .map(|(&(control, size), cell)| {
                let mut view =
                    self.laid_out(style, control, self.control_view(style, control, size));
                if let Some(page) = self
                    .settings_page(control)
                    .filter(|_| !self.center.editing.on)
                {
                    view = view
                        .on_long_press(Message::Center(Event::Held(page)))
                        .on_secondary_press(move |_, _| Message::Center(Event::Held(page)));
                }
                // Small, a control is round, in the middle of its column.
                let across = if size == Size::Small {
                    Align::Center
                } else {
                    Align::Fill
                };
                let view = view
                    .align(across, Align::Fill)
                    .cell(
                        whole(cell.column),
                        whole(cell.row),
                        whole(cell.width),
                        whole(cell.height),
                    )
                    .key(control.id);
                (view, self.dragging(control.id))
            })
            .partition(|(_, dragging)| !dragging);
        // The one dragged over the others.
        cells.extend(dragged);
        let mut cells: Vec<View<Message>> = cells.into_iter().map(|(view, _)| view).collect();
        // Every column there, however few controls are, for each to be a
        // quarter of the card.
        cells.extend((0..COLUMNS).map(|column| empty().cell(whole(column), 0, 1, 1)));
        let grid = grid(cells)
            .grid_spacing(SPACING, SPACING)
            .grid_homogeneous(true, false)
            .on_placed(|placed| Message::Center(Event::GridPlaced(placed)));
        let mut parts = vec![grid];
        parts.extend(pills);
        Some(column(parts))
    }

    fn settings_page(&self, control: &Control) -> Option<&'static str> {
        match control.id {
            "network" => Some(self.center.network.settings_page()),
            _ => control.settings_page,
        }
    }

    fn control_view(&self, style: &Style, control: &Control, size: Size) -> View<Message> {
        match control.id {
            "media" => self.media_view(style, size == Size::Wide),
            "network" => self.network_view(style, size),
            "bluetooth" => self.bluetooth_view(style, size),
            "display" => self.display_view(style),
            "sound" => self.sound_view(style),
            "power-mode" => {
                let (_, active) = self.center.power_modes();
                let (mode, icon) = PROFILES
                    .iter()
                    .find(|(name, _, _)| *name == active)
                    .map_or((control.title, POWER_MODE_ICON), |&(_, mode, icon)| {
                        (mode, icon)
                    });
                let tooltip = gettext_f("Power Mode: {mode}", &[("mode", &gettext(mode))]);
                plain_tile(
                    style,
                    icon,
                    &control.title(),
                    size,
                    active != "balanced",
                    control.id,
                )
                .tooltip(tooltip)
            }
            "hdr" => plain_tile(
                style,
                control.icon,
                &control.title(),
                size,
                self.control_on(control.id).unwrap_or(false),
                control.id,
            )
            .on_placed(|placed| Message::Center(Event::OpenerPlaced(Page::Hdr, placed))),
            id => plain_tile(
                style,
                control.icon,
                &control.title(),
                size,
                self.control_on(id).unwrap_or(false),
                control.id,
            ),
        }
    }

    pub(super) fn control_pressed(&mut self, id: &str) {
        match id {
            "dark-style" => {
                if let Some(interface) = &self.interface {
                    let dark = interface.string("color-scheme") == "prefer-dark";
                    let scheme = if dark { "default" } else { "prefer-dark" };
                    let _ = interface.set_string("color-scheme", scheme);
                }
            }
            "keep-awake" => {
                let awake = !self.shell.wayland.kept_awake();
                self.shell.wayland.keep_awake(awake);
            }
            "power-mode" => self.center.next_power_mode(),
            "hdr" => self.hdr_pressed(),
            "do-not-disturb" => {
                if let Some(quiet) = self.quiet() {
                    self.set_quiet(!quiet);
                }
            }
            "microphone" => {
                if let Some(audio) = &self.center.services.audio {
                    let muted = bus::flag(Some(audio), "InputMuted");
                    bus::call(audio, "SetInputMuted", Some((!muted,).to_variant()));
                }
            }
            id => {
                if let Some((settings, key)) =
                    Switched::of(id).and_then(|switched| self.switch_settings(switched))
                {
                    let _ = settings.set_boolean(key, !settings.boolean(key));
                }
            }
        }
    }
}

impl super::Center {
    pub(super) fn layout(&self) -> Vec<(String, Size)> {
        self.settings.layout.as_ref().map_or_else(
            || {
                DEFAULT_LAYOUT
                    .iter()
                    .map(|&(id, size)| (id.to_owned(), size))
                    .collect()
            },
            |settings| layout::read(settings.get("layout")),
        )
    }

    fn power_modes(&self) -> (Vec<&'static str>, String) {
        let profiles = self.services.profiles.as_ref();
        let offered: Vec<String> = bus::cached::<Vec<glib::VariantDict>>(profiles, "Profiles")
            .unwrap_or_default()
            .iter()
            .filter_map(|profile| profile.lookup::<String>("Profile").ok().flatten())
            .collect();
        let modes = PROFILES
            .iter()
            .map(|&(name, _, _)| name)
            .filter(|name| offered.iter().any(|offered| offered == name))
            .collect();
        let active =
            bus::cached(profiles, "ActiveProfile").unwrap_or_else(|| "balanced".to_owned());
        (modes, active)
    }

    fn next_power_mode(&self) {
        let (modes, active) = self.power_modes();
        let Some(current) = modes.iter().position(|mode| *mode == active) else {
            return;
        };
        let next = modes[(current + 1) % modes.len()];
        if let Some(profiles) = &self.services.profiles {
            bus::set_property(profiles, "ActiveProfile", next.to_variant());
        }
    }
}

fn plain_tile(
    style: &Style,
    icon: &str,
    title: &str,
    size: Size,
    on: bool,
    id: &'static str,
) -> View<Message> {
    let pressed = Message::Center(Event::Pressed(id));
    if size == Size::Small {
        let small = overlay([symbol(icon, SYMBOL).align(Align::Center, Align::Center)])
            .least(TILE, TILE)
            .radius(TILE / 2.0);
        let small = if on {
            small.chosen(style, true).inset(style)
        } else {
            small.control(style, true)
        };
        return small.sinks().tooltip(title.to_owned()).on_press(pressed);
    }
    let round = overlay([symbol(icon, SYMBOL).align(Align::Center, Align::Center)])
        .least(TILE_ICON, TILE_ICON)
        .radius(TILE_ICON / 2.0)
        .align(Align::Start, Align::Center);
    let round = if on {
        round.chosen(style, true).inset(style)
    } else {
        round
            .fill(Paint::Current(style.controls(style.glass).fill))
            .inset(style)
    };
    overlay([row([round, titled(title, None)])
        .spacing(TILE_SPACING)
        .margin(TILE_SIDES)])
    .least(0.0, TILE)
    .radius(TILE / 2.0)
    .control(style, true)
    .sinks()
    .tooltip(title.to_owned())
    .on_press(pressed)
}

pub(super) struct Switchable<'a> {
    pub(super) icon: &'a str,
    pub(super) title: String,
    pub(super) subtitle: String,
    pub(super) on: bool,
    pub(super) waiting: bool,
}

pub(super) fn switch_tile(
    style: &Style,
    shown: &Switchable,
    size: Size,
    switched: Message,
    opened: Message,
    page: Page,
) -> View<Message> {
    let small = size == Size::Small;
    let round = overlay([symbol(shown.icon, SYMBOL)
        .pulses(shown.waiting)
        .align(Align::Center, Align::Center)])
    .least(TILE_ICON, TILE_ICON)
    .radius(TILE_ICON / 2.0);
    let round = if shown.on {
        round.chosen(style, true).inset(style)
    } else {
        round.control(style, true)
    };
    let round = round
        .sinks()
        .tooltip(shown.title.clone())
        .on_press(switched)
        .margin(Sides {
            top: TILE_ICON_INSET,
            right: if small { TILE_ICON_INSET } else { 0.0 },
            bottom: TILE_ICON_INSET,
            left: TILE_ICON_INSET,
        })
        .align(Align::Start, Align::Center);
    let tile = if small {
        overlay([round]).least(TILE, TILE)
    } else {
        overlay([row([
            round,
            titled(&shown.title, Some(&shown.subtitle)).margin(OPENER_SIDES),
        ])])
        .least(0.0, TILE)
        .on_press(opened)
        .on_placed(move |placed| Message::Center(Event::OpenerPlaced(page, placed)))
    };
    tile.radius(TILE / 2.0).control(style, true)
}

pub(super) fn titled(title: &str, subtitle: Option<&str>) -> View<Message> {
    let mut lines = vec![
        label(title)
            .font(TITLE_FONT)
            .ellipsize()
            .align(Align::Start, Align::Center),
    ];
    if let Some(subtitle) = subtitle.filter(|subtitle| !subtitle.is_empty()) {
        lines.push(
            label(subtitle)
                .font(SUBTITLE_FONT)
                .opacity(SUBTITLE_OPACITY)
                .ellipsize()
                .align(Align::Start, Align::Center),
        );
    }
    column(lines)
        .expand(true, false)
        .align(Align::Fill, Align::Center)
}

fn whole(count: u32) -> usize {
    usize::try_from(count).unwrap_or(usize::MAX)
}
