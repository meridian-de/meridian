//! The controls on the card, each where the layout the user keeps puts
//! it: four columns, a control taking one to all of them and one or two
//! rows. A control whose service is missing takes no room, and the ones
//! after it close up. Tiles that are one button switch a setting; held
//! long or clicked with the secondary button, a control opens its page of
//! Settings.

use std::borrow::Cow;

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f, gettext_noop};
use meridian_toolkit::{
    Align, Axis, Paint, Sides, View, column, empty, grid, label, overlay, pages, row, style::Style,
    symbol,
};

use super::{Event, custom::Made, parts::SYMBOL};
use crate::{
    bar::{Bars, Message},
    control_center::{
        bus,
        layout::{self, COLUMNS, Size},
    },
    kept_settings::KeptSettings,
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
    (AUTO_BRIGHTNESS, Size::Medium),
    ("display", Size::Wide),
    ("sound", Size::Wide),
];
pub(super) const AUTO_BRIGHTNESS: &str = "auto-brightness";
pub(super) const AUTO_BRIGHTNESS_PLACED: &str = "auto-brightness-placed";
const MADE_PREFIX: &str = "custom:";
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
pub(super) const SWITCH: f32 = 104.0;
const SWITCH_RADIUS: f32 = 22.0;
const SWITCH_PADDING: Sides = Sides {
    top: 12.0,
    right: 12.0,
    bottom: 11.0,
    left: 12.0,
};
const SWITCH_ICON: f32 = 32.0;
const SWITCH_ICON_RADIUS: f32 = 11.0;
const SWITCH_TITLE_LINES: usize = 2;
const SWITCH_TITLE_FONT: &str = "Adwaita Sans Bold 10";
const SWITCH_SPACING: f32 = 6.0;
const SHELF_PAGE: usize = 8;
const SHELF_ACROSS: usize = 4;
const SHELF_SPACING: f32 = 10.0;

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
    pub(super) id: Cow<'static, str>,
    title: Cow<'static, str>,
    pub(super) icon: Cow<'static, str>,
    pub(super) sizes: &'static [Size],
    settings_page: Option<&'static str>,
    pub(super) made: Option<Made>,
}

impl Control {
    pub(super) fn made(id: &str, title: String, icon: String, made: Made) -> Self {
        Self {
            id: Cow::Owned(format!("{MADE_PREFIX}{id}")),
            title: Cow::Owned(title),
            icon: Cow::Owned(icon),
            sizes: BUTTON_SIZES,
            settings_page: Some("control-center"),
            made: Some(made),
        }
    }

    pub(super) fn title(&self) -> String {
        if self.made.is_some() {
            self.title.clone().into_owned()
        } else {
            gettext(self.title.as_ref())
        }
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
        id: Cow::Borrowed("media"),
        title: Cow::Borrowed(gettext_noop("Media")),
        icon: Cow::Borrowed("audio-x-generic-symbolic"),
        sizes: &[Size::Large, Size::Wide],
        settings_page: None,
        made: None,
    },
    Control {
        id: Cow::Borrowed("network"),
        title: Cow::Borrowed(gettext_noop("Wi-Fi")),
        icon: Cow::Borrowed("network-wireless-symbolic"),
        sizes: TILE_SIZES,
        settings_page: Some("wifi"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("bluetooth"),
        title: Cow::Borrowed(gettext_noop("Bluetooth")),
        icon: Cow::Borrowed("bluetooth-active-symbolic"),
        sizes: TILE_SIZES,
        settings_page: Some("bluetooth"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("dark-style"),
        title: Cow::Borrowed(gettext_noop("Dark Style")),
        icon: Cow::Borrowed("weather-clear-night-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("appearance"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("keep-awake"),
        title: Cow::Borrowed(gettext_noop("Keep the Screen On")),
        icon: Cow::Borrowed("preferences-desktop-screensaver-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("power"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("power-mode"),
        title: Cow::Borrowed(gettext_noop("Power Mode")),
        icon: Cow::Borrowed(POWER_MODE_ICON),
        sizes: BUTTON_SIZES,
        settings_page: Some("power"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("do-not-disturb"),
        title: Cow::Borrowed(gettext_noop("Do Not Disturb")),
        icon: Cow::Borrowed("notifications-disabled-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("notifications"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("night-light"),
        title: Cow::Borrowed(gettext_noop("Night Light")),
        icon: Cow::Borrowed("night-light-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("displays"),
        made: None,
    },
    Control {
        id: Cow::Borrowed(AUTO_BRIGHTNESS),
        title: Cow::Borrowed(gettext_noop("Automatic Brightness")),
        icon: Cow::Borrowed("display-brightness-auto-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("displays"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("glass"),
        title: Cow::Borrowed(gettext_noop("Glass")),
        icon: Cow::Borrowed("weather-fog-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("appearance"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("animations"),
        title: Cow::Borrowed(gettext_noop("Animations")),
        icon: Cow::Borrowed("view-reveal-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("appearance"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("performance-overlay"),
        title: Cow::Borrowed(gettext_noop("Performance Overlay")),
        icon: Cow::Borrowed("system-run-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("behaviour"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("rotation-lock"),
        title: Cow::Borrowed(gettext_noop("Rotation Lock")),
        icon: Cow::Borrowed("rotation-locked-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("behaviour"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("microphone"),
        title: Cow::Borrowed(gettext_noop("Mute Microphone")),
        icon: Cow::Borrowed("microphone-disabled-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("sound"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("hdr"),
        title: Cow::Borrowed(gettext_noop("HDR")),
        icon: Cow::Borrowed("video-display-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("displays"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("display"),
        title: Cow::Borrowed(gettext_noop("Display")),
        icon: Cow::Borrowed("display-brightness-symbolic"),
        sizes: &[Size::Wide],
        settings_page: Some("displays"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("sound"),
        title: Cow::Borrowed(gettext_noop("Sound")),
        icon: Cow::Borrowed("audio-volume-high-symbolic"),
        sizes: &[Size::Wide],
        settings_page: Some("sound"),
        made: None,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape {
    Card(Size),
    Shelf,
}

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
            AUTO_BRIGHTNESS => Self::Displays("auto-brightness"),
            "glass" => Self::Appearance("glass"),
            "animations" => Self::Interface("enable-animations"),
            "performance-overlay" => Self::Behaviour("performance-overlay"),
            "rotation-lock" => Self::Behaviour("rotation-locked"),
            _ => return None,
        })
    }
}

impl Bars {
    fn switch_settings(&self, switched: Switched) -> Option<(&KeptSettings, &'static str)> {
        let (settings, key) = match switched {
            Switched::Displays(key) => (self.center.settings.displays.as_ref(), key),
            Switched::Appearance(key) => (self.center.settings.appearance.as_ref(), key),
            Switched::Interface(key) => (self.interface.as_ref(), key),
            Switched::Behaviour(key) => (self.center.settings.behaviour.as_ref(), key),
        };
        settings
            .filter(|settings| settings.has_key(key))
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

    pub(super) fn shown_in(&self, layout: &[(String, Size)]) -> Vec<(&Control, Size)> {
        layout
            .iter()
            .filter_map(|(id, size)| {
                let control = self.control(id)?;
                self.control_view_shows(&control.id)
                    .then(|| (control, control.size_for(*size)))
            })
            .collect()
    }

    pub(super) fn controls(&self) -> impl Iterator<Item = &Control> {
        CONTROLS.iter().chain(self.center.custom.controls())
    }

    pub(super) fn control(&self, id: &str) -> Option<&Control> {
        self.controls().find(|control| control.id == id)
    }

    pub(super) fn control_view_shows(&self, id: &str) -> bool {
        match id {
            "media" => true,
            made if made.starts_with(MADE_PREFIX) => true,
            "network" => self.center.network.shows(),
            "bluetooth" => self.center.bluetooth.shows(),
            "display" => self.display_shows(),
            "sound" => self.center.volume().is_some(),
            AUTO_BRIGHTNESS => self.center.light_sensor() && self.control_on(id).is_some(),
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
                let mut view = self.laid_out(
                    style,
                    control,
                    self.control_view(style, control, Shape::Card(size)),
                );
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
                    .key(control.id.as_ref());
                (view, self.dragging(&control.id))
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

    pub(super) fn shelf_switches(&self, style: &Style) -> View<Message> {
        let shown: Vec<&Control> = self
            .shown_in(&self.layout_shown())
            .into_iter()
            .map(|(control, _)| control)
            .filter(|control| !matches!(control.id.as_ref(), "media" | "display" | "sound"))
            .collect();
        let count = shown.len().div_ceil(SHELF_PAGE).max(1);
        let page = self.center.shelf_page.min(count - 1);
        let turned = shown.chunks(SHELF_PAGE).map(|switches| {
            let mut cells: Vec<View<Message>> = switches
                .iter()
                .enumerate()
                .map(|(at, control)| {
                    let mut view = self.control_view(style, control, Shape::Shelf);
                    if let Some(page) = self.settings_page(control) {
                        view = view
                            .on_long_press(Message::Center(Event::Held(page)))
                            .on_secondary_press(move |_, _| Message::Center(Event::Held(page)));
                    }
                    view.cell(at % SHELF_ACROSS, at / SHELF_ACROSS, 1, 1)
                        .key(control.id.as_ref())
                })
                .collect();
            cells.extend((0..SHELF_ACROSS).map(|column| empty().cell(column, 0, 1, 1)));
            grid(cells)
                .grid_spacing(SHELF_SPACING, SHELF_SPACING)
                .grid_homogeneous(true, false)
        });
        let mut parts = vec![
            pages(Axis::Across, turned)
                .showing(page)
                .on_turned(|page| Message::Center(Event::ShelfTurned(page))),
        ];
        if count > 1 {
            parts.push(crate::app_grid::dots(count, page));
        }
        column(parts).spacing(SHELF_SPACING)
    }

    fn settings_page(&self, control: &Control) -> Option<&'static str> {
        match control.id.as_ref() {
            "network" => Some(self.center.network.settings_page()),
            _ => control.settings_page,
        }
    }

    pub(super) fn control_view(
        &self,
        style: &Style,
        control: &Control,
        shape: Shape,
    ) -> View<Message> {
        let id = control.id.as_ref();
        match id {
            "media" => self.media_view(style, shape == Shape::Card(Size::Wide)),
            "network" => self.network_view(style, shape),
            "bluetooth" => self.bluetooth_view(style, shape),
            "display" => self.display_view(style),
            "sound" => self.sound_view(style),
            "power-mode" => {
                let (_, active) = self.center.power_modes();
                let (mode, icon) = PROFILES
                    .iter()
                    .find(|(name, _, _)| *name == active)
                    .map_or_else(
                        || (control.title(), POWER_MODE_ICON),
                        |&(_, mode, icon)| (gettext(mode), icon),
                    );
                let tooltip = gettext_f("Power Mode: {mode}", &[("mode", &mode)]);
                // The card's small and medium tiles leave the mode to the
                // tooltip; a switch on the shelf has a line for it.
                let subtitle = (shape == Shape::Shelf).then_some(mode.as_str());
                plain_tile(
                    style,
                    (icon, &control.title(), subtitle),
                    shape,
                    active != "balanced",
                    id,
                )
                .tooltip(tooltip)
            }
            _ if control.made.is_some() => {
                let told = self.center.custom.told(id);
                plain_tile(
                    style,
                    (&control.icon, &control.title(), Some(&told.line)),
                    shape,
                    told.on,
                    id,
                )
            }
            _ => plain_tile(
                style,
                (&control.icon, &control.title(), None),
                shape,
                self.control_on(id).unwrap_or(false),
                id,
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
            made if made.starts_with(MADE_PREFIX) => self.made_pressed(made),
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
    (icon, title, subtitle): (&str, &str, Option<&str>),
    shape: Shape,
    on: bool,
    id: &str,
) -> View<Message> {
    let pressed = Message::Center(Event::Pressed(id.to_owned()));
    let size = match shape {
        Shape::Card(size) => size,
        Shape::Shelf => {
            let state = subtitle.map_or_else(
                || if on { gettext("On") } else { gettext("Off") },
                str::to_owned,
            );
            return shelf_switch(style, (icon, title, &state), on, false, None)
                .tooltip(title.to_owned())
                .on_press(pressed);
        }
    };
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
    overlay([row([round, titled(title, subtitle)])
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
    shape: Shape,
    switched: Message,
    opened: Message,
) -> View<Message> {
    let size = match shape {
        Shape::Card(size) => size,
        Shape::Shelf => {
            return shelf_switch(
                style,
                (shown.icon, &shown.title, &shown.subtitle),
                shown.on,
                shown.waiting,
                Some(switched),
            )
            .on_press(opened);
        }
    };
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
    };
    tile.radius(TILE / 2.0).control(style, true)
}

fn shelf_switch(
    style: &Style,
    (icon, title, state): (&str, &str, &str),
    on: bool,
    waiting: bool,
    switched: Option<Message>,
) -> View<Message> {
    let square = overlay([symbol(icon, SYMBOL)
        .pulses(waiting)
        .align(Align::Center, Align::Center)])
    .least(SWITCH_ICON, SWITCH_ICON)
    .radius(SWITCH_ICON_RADIUS);
    let mut square = if on {
        square.chosen(style, true).inset(style)
    } else {
        square
            .fill(Paint::Current(style.controls(style.glass).fill))
            .inset(style)
    };
    if let Some(switched) = switched {
        square = square.sinks().tooltip(title.to_owned()).on_press(switched);
    }
    let words = column([
        label(title)
            .font(SWITCH_TITLE_FONT)
            .lines(SWITCH_TITLE_LINES)
            .whole_words()
            .align(Align::Start, Align::Start),
        label(state)
            .font(SUBTITLE_FONT)
            .opacity(SUBTITLE_OPACITY)
            .ellipsize()
            .align(Align::Start, Align::Start),
    ])
    .expand(true, false)
    .align(Align::Fill, Align::Start);
    // One under the other, the words never over the icon: a title that
    // wraps makes the switch taller rather than reaching up to it.
    overlay([column([square.align(Align::Start, Align::Start), words])
        .spacing(SWITCH_SPACING)
        .margin(SWITCH_PADDING)])
    .least(0.0, SWITCH)
    .radius(SWITCH_RADIUS)
    .control(style, true)
    .sinks()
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
