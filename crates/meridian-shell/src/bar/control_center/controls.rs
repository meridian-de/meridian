//! The controls on the card, each where the layout the user keeps puts
//! it: four columns, a control taking one to all of them and one or two
//! rows, on pages of as many rows as are kept. A control whose service is
//! missing takes no room, and the ones after it close up. Tiles that are one
//! button switch a setting; held long or clicked with the secondary button, a
//! control opens its page of Settings.
//!
//! One grid holds the tiles of every page, each drawn a page's width on for
//! each page before its own, so that a tile going from one page to another
//! glides there and goes on being dragged.

use crate::config;
use meridian_config::groups;
use std::borrow::Cow;

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f, gettext_noop};
use meridian_toolkit::{
    Align, Axis, Font, Haptic, Insets, Spring, View, Weight, Widget, WidgetAccess, WidgetInput,
    WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion, carousel, column, empty, grid, label,
    overlay, row, symbol,
};

use super::{CARD_PADDING, Event, airplane::AIRPLANE_MODE, custom::Made};
use crate::{
    app_grid::dots,
    bar::{Bars, Message},
    control_center::{
        bus,
        layout::{self, COLUMNS, Size},
    },
    kept_settings::KeptSettings,
};

pub(super) const AUTO_BRIGHTNESS: &str = "auto-brightness";
pub(super) const MOBILE_DATA: &str = "mobile-data";
const MADE_PREFIX: &str = "custom:";
const BUTTON_SIZES: &[Size] = &[Size::Small, Size::Medium];
const TILE_SIZES: &[Size] = &[Size::Medium, Size::Small];
const MEDIA_SIZES: &[Size] = &[Size::Large, Size::Wide, Size::Medium];
const SLIDER_SIZES: &[Size] = &[Size::Medium, Size::Wide];
const SPACING: f32 = 10.0;
const DOTS_ABOVE: f32 = 4.0;
const TILE_SIDES: Insets = Insets {
    top: 0.0,
    right: 14.0,
    bottom: 0.0,
    left: 9.0,
};
const TILE_SPACING: f32 = 8.0;
const OPENER_SIDES: Insets = Insets {
    top: 0.0,
    right: 14.0,
    bottom: 0.0,
    left: 9.0,
};
const TILE_TURN: Spring = Spring::SWIFT;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Tiles {
    pub(crate) height: f32,
    pub(crate) icon: f32,
    pub(super) symbol: f32,
    small_symbol: f32,
    spacing: f32,
}

impl Tiles {
    fn icon_inset(self) -> f32 {
        (self.height - self.icon) / 2.0
    }
}

pub(crate) const CARD_TILES: Tiles = Tiles {
    height: 52.0,
    icon: 34.0,
    symbol: 18.0,
    small_symbol: 20.0,
    spacing: SPACING,
};
pub(crate) const WHOLE_TILES: Tiles = Tiles {
    height: 72.0,
    icon: 40.0,
    symbol: 22.0,
    small_symbol: 24.0,
    spacing: 8.0,
};
const TITLE_FONT: Font = Font::BODY.weight(Weight::SEMI_BOLD);
const SUBTITLE_FONT: Font = Font::BODY.size(9.17);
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
        sizes: MEDIA_SIZES,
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
        icon: Cow::Borrowed("bluetooth-symbolic"),
        sizes: TILE_SIZES,
        settings_page: Some("bluetooth"),
        made: None,
    },
    Control {
        id: Cow::Borrowed(MOBILE_DATA),
        title: Cow::Borrowed(gettext_noop("Mobile Data")),
        icon: Cow::Borrowed("network-cellular-signal-excellent-symbolic"),
        sizes: TILE_SIZES,
        settings_page: Some("mobile-network"),
        made: None,
    },
    Control {
        id: Cow::Borrowed(AIRPLANE_MODE),
        title: Cow::Borrowed(gettext_noop("Airplane Mode")),
        icon: Cow::Borrowed("airplane-mode-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("network"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("stream"),
        title: Cow::Borrowed(gettext_noop("Stream")),
        icon: Cow::Borrowed("video-display-symbolic"),
        sizes: TILE_SIZES,
        settings_page: Some("streaming"),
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
        icon: Cow::Borrowed("keep-awake-symbolic"),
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
        id: Cow::Borrowed("torch"),
        title: Cow::Borrowed(gettext_noop("Torch")),
        icon: Cow::Borrowed("torch-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: None,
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
        icon: Cow::Borrowed("display-hdr-symbolic"),
        sizes: BUTTON_SIZES,
        settings_page: Some("displays"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("display"),
        title: Cow::Borrowed(gettext_noop("Display")),
        icon: Cow::Borrowed("display-brightness-symbolic"),
        sizes: SLIDER_SIZES,
        settings_page: Some("displays"),
        made: None,
    },
    Control {
        id: Cow::Borrowed("sound"),
        title: Cow::Borrowed(gettext_noop("Sound")),
        icon: Cow::Borrowed("audio-volume-high-symbolic"),
        sizes: SLIDER_SIZES,
        settings_page: Some("sound"),
        made: None,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Switched {
    NightLight,
    AutoBrightness,
    RotationLock,
    AirplaneMode,
    PerformanceOverlay,
    Animations,
    Appearance(&'static str),
}

impl Switched {
    fn of(id: &str) -> Option<Self> {
        Some(match id {
            "night-light" => Self::NightLight,
            AUTO_BRIGHTNESS => Self::AutoBrightness,
            "glass" => Self::Appearance("glass"),
            "animations" => Self::Animations,
            "performance-overlay" => Self::PerformanceOverlay,
            "rotation-lock" => Self::RotationLock,
            AIRPLANE_MODE => Self::AirplaneMode,
            _ => return None,
        })
    }

    fn display_setting(self) -> Option<fn(&mut groups::Displays) -> &mut bool> {
        match self {
            Self::NightLight => Some(|displays| &mut displays.night_light),
            Self::AutoBrightness => Some(|displays| &mut displays.auto_brightness),
            _ => None,
        }
    }

    fn toggle(self) -> Option<fn(&mut groups::Toggles) -> &mut bool> {
        match self {
            Self::RotationLock => Some(|toggles| &mut toggles.rotation_locked),
            Self::AirplaneMode => Some(|toggles| &mut toggles.airplane_mode),
            _ => None,
        }
    }

    fn performance_setting(self) -> Option<fn(&mut groups::Performance) -> &mut bool> {
        (self == Self::PerformanceOverlay).then_some(|performance| &mut performance.overlay)
    }

    fn motion_setting(self) -> Option<fn(&mut groups::Motion) -> &mut bool> {
        (self == Self::Animations).then_some(|motion| &mut motion.animations)
    }
}

impl Bars {
    fn switch_settings(&self, switched: Switched) -> Option<(&KeptSettings, &'static str)> {
        let (settings, key) = match switched {
            Switched::NightLight
            | Switched::AutoBrightness
            | Switched::RotationLock
            | Switched::AirplaneMode
            | Switched::PerformanceOverlay
            | Switched::Animations => return None,
            Switched::Appearance(key) => (self.center.settings.appearance.as_ref(), key),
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
            "do-not-disturb" => Some(Self::quiet()),
            "torch" => self.center.torch.as_ref().map(super::torch::Torch::lit),
            "hdr" => {
                let capable = self.center.hdr.as_ref()?.capable();
                (!capable.is_empty()).then(|| capable.iter().any(|head| head.hdr))
            }
            "microphone" => {
                (bus::owned(audio) && bus::flag(audio, "Available") && bus::flag(audio, "HasInput"))
                    .then(|| bus::flag(audio, "InputMuted"))
            }
            _ => {
                let switched = Switched::of(id)?;
                if let Some(setting) = switched.display_setting() {
                    return Some(*setting(&mut config::get::<groups::Displays>()));
                }
                if let Some(toggle) = switched.toggle() {
                    return Some(*toggle(&mut config::get::<groups::Toggles>()));
                }
                if let Some(setting) = switched.performance_setting() {
                    return Some(*setting(&mut config::get::<groups::Performance>()));
                }
                if let Some(setting) = switched.motion_setting() {
                    return Some(*setting(&mut config::get::<groups::Motion>()));
                }
                let (settings, key) = self.switch_settings(switched)?;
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
            MOBILE_DATA => self.center.network.mobile_shows(),
            "stream" => self.stream_shows(),
            "display" => self.display_shows(),
            "sound" => self.center.volume().is_some(),
            AUTO_BRIGHTNESS => self.center.light_sensor() && self.control_on(id).is_some(),
            _ => self.control_on(id).is_some(),
        }
    }

    pub(super) fn tiles(&self) -> Tiles {
        if self.whole_on().is_some() {
            WHOLE_TILES
        } else {
            CARD_TILES
        }
    }

    pub(super) fn controls_view(&self) -> View<Message> {
        let shown = self.shown_in(&self.layout_shown());
        let pills = self.edit_pills().key("pills");
        if shown.is_empty() {
            return pills;
        }
        let sizes: Vec<Size> = shown.iter().map(|&(_, size)| size).collect();
        let placed = layout::pack(&sizes, self.tile_rows());
        let count = layout::page_count(&placed);
        let showing = self.center.tile_page.min(whole(count - 1));
        let pitch = self.tile_pitch();
        let mut cells: Vec<View<Message>> = shown
            .iter()
            .zip(placed)
            .map(|(&(control, size), cell)| {
                let mut view = self.laid_out(control, self.control_view(control, size), cell.page);
                if let Some(page) = self
                    .settings_page(control)
                    .filter(|_| !self.center.editing.on)
                {
                    view = view
                        .on_long_press(Message::Center(Event::Held(page)))
                        .on_secondary_press(move |_, _| Message::Center(Event::Held(page)));
                }
                #[expect(clippy::cast_precision_loss, reason = "a few pages")]
                let on_page = cell.page as f32 * pitch;
                view.align(Align::Fill, Align::Fill)
                    .cell(
                        whole(cell.column),
                        whole(cell.row),
                        whole(cell.width),
                        whole(cell.height),
                    )
                    .offset(on_page, 0.0)
                    .key(control.id.as_ref())
            })
            .collect();
        // Every column there, however few controls are, for each to be a
        // quarter of the card.
        cells.extend((0..COLUMNS).map(|column| empty().cell(whole(column), 0, 1, 1)));
        let spacing = self.tiles().spacing;
        let grid = grid(cells)
            .grid_spacing(spacing, spacing)
            .grid_homogeneous(true, false)
            .on_placed(|placed| Message::Center(Event::GridPlaced(placed)))
            .input_overflow()
            .margin(Insets {
                left: CARD_PADDING.left,
                right: CARD_PADDING.right,
                ..Insets::default()
            });
        // As many as the pages are, for them to turn; the grid holds them all.
        let turning = carousel(
            Axis::Across,
            std::iter::once(grid.into()).chain((1..count).map(|_| empty())),
        )
        .page(showing)
        .on_page_changed(|page| Message::Center(Event::TilesTurned(page)));
        let mut tiles = vec![View::from(turning.key("pages"))];
        tiles.extend(self.carried_tile());
        // Out to the card's edges, for a page to turn across all of it.
        let mut parts = vec![
            overlay(tiles)
                .margin(Insets {
                    left: -CARD_PADDING.left,
                    right: -CARD_PADDING.right,
                    ..Insets::default()
                })
                .key("tiles"),
        ];
        if count > 1 {
            parts.push(
                dots(whole(count), showing)
                    .margin(Insets {
                        top: DOTS_ABOVE,
                        ..Insets::default()
                    })
                    .key("dots"),
            );
        }
        parts.push(pills);
        column(parts).into()
    }

    pub(super) fn tile_rows(&self) -> u32 {
        let room = self
            .whole_on()
            .filter(|output| Self::sideways(output))
            .and(self.center.tiles_room);
        room.map_or_else(super::Center::rows, |room| {
            let tiles = self.tiles();
            let fit = (room - DOTS_ABOVE - crate::app_grid::DOTS + tiles.spacing)
                / (tiles.height + tiles.spacing);
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a few rows, at least the two a large tile takes"
            )]
            let rows = fit.floor().max(2.0) as u32;
            rows
        })
    }

    fn settings_page(&self, control: &Control) -> Option<&'static str> {
        match control.id.as_ref() {
            "network" => Some(self.center.network.settings_page()),
            _ => control.settings_page,
        }
    }

    pub(super) fn control_view(&self, control: &Control, size: Size) -> View<Message> {
        let id = control.id.as_ref();
        match id {
            "media" => self.media_view(size),
            "network" => self.network_view(size),
            "bluetooth" => self.bluetooth_view(size),
            MOBILE_DATA => self.mobile_view(size),
            "stream" => self.stream_view(size),
            "display" => self.display_view(),
            "sound" => self.sound_view(),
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
                plain_tile(
                    self.tiles(),
                    (icon, &control.title(), Some(&mode)),
                    size,
                    (active != "balanced", super::Center::tints()),
                    id,
                )
                .tooltip(tooltip)
            }
            _ if control.made.is_some() => {
                let told = self.center.custom.told(id);
                plain_tile(
                    self.tiles(),
                    (&control.icon, &control.title(), Some(&told.line)),
                    size,
                    (told.on, super::Center::tints()),
                    id,
                )
            }
            _ => {
                let on = self.control_on(id).unwrap_or(false);
                let title = short_name(id).unwrap_or_else(|| control.title());
                let state = if on { gettext("On") } else { gettext("Off") };
                plain_tile(
                    self.tiles(),
                    (&control.icon, &title, Some(&state)),
                    size,
                    (on, super::Center::tints()),
                    id,
                )
                .tooltip(control.title())
            }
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
            "torch" => self.torch_pressed(),
            made if made.starts_with(MADE_PREFIX) => self.made_pressed(made),
            "do-not-disturb" => Self::set_quiet(!Self::quiet()),
            "microphone" => {
                if let Some(audio) = &self.center.services.audio {
                    let muted = bus::flag(Some(audio), "InputMuted");
                    bus::call(audio, "SetInputMuted", Some((!muted,).to_variant()));
                }
            }
            id => {
                let Some(switched) = Switched::of(id) else {
                    return;
                };
                if let Some(setting) = switched.display_setting() {
                    config::change::<groups::Displays>(|displays| {
                        let on = setting(displays);
                        *on = !*on;
                    });
                } else if let Some(toggle) = switched.toggle() {
                    config::change::<groups::Toggles>(|toggles| {
                        let on = toggle(toggles);
                        *on = !*on;
                    });
                } else if let Some(setting) = switched.performance_setting() {
                    config::change::<groups::Performance>(|performance| {
                        let on = setting(performance);
                        *on = !*on;
                    });
                } else if let Some(setting) = switched.motion_setting() {
                    config::change::<groups::Motion>(|motion| {
                        let on = setting(motion);
                        *on = !*on;
                    });
                } else if let Some((settings, key)) = self.switch_settings(switched) {
                    let _ = settings.set_boolean(key, !settings.boolean(key));
                }
            }
        }
    }
}

impl super::Center {
    pub(super) fn rows() -> u32 {
        let rows = config::get::<groups::ControlCenter>().visible_rows;
        rows.clamp(
            groups::ControlCenter::FEWEST_ROWS,
            groups::ControlCenter::MOST_ROWS,
        )
    }

    pub(super) fn tints() -> bool {
        config::get::<groups::ControlCenter>().tint_tiles
    }

    pub(super) fn layout() -> Vec<(String, Size)> {
        layout::read(config::get::<groups::ControlCenter>().layout)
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
    tiles: Tiles,
    (icon, title, subtitle): (&str, &str, Option<&str>),
    size: Size,
    (on, tints): (bool, bool),
    id: &str,
) -> View<Message> {
    let pressed = Message::Center(Event::Pressed(id.to_owned()));
    if size == Size::Small {
        return small_tile(tiles, icon, on, false)
            .tooltip(title.to_owned())
            .on_press(pressed)
            .haptic(Haptic::Control);
    }
    plate(
        tiles,
        overlay![
            row![
                round_icon(tiles, icon, on, false).align(Align::Start, Align::Center),
                titled(title, subtitle),
            ]
            .spacing(TILE_SPACING)
            .margin(TILE_SIDES)
        ],
        on && tints,
    )
    .press_scale()
    .tooltip(title.to_owned())
    .on_press(pressed)
    .haptic(Haptic::Control)
}

fn small_tile(tiles: Tiles, icon: &str, on: bool, waiting: bool) -> View<Message> {
    let small = overlay![
        symbol(icon, tiles.small_symbol)
            .pulses(waiting)
            .align(Align::Center, Align::Center)
    ]
    .min_size(tiles.height, tiles.height)
    .radius(tiles.height / 2.0);
    if on { small.lit() } else { small.control(true) }.press_scale()
}

fn round_icon(tiles: Tiles, icon: &str, on: bool, waiting: bool) -> View<Message> {
    let round = overlay![
        symbol(icon, tiles.symbol)
            .pulses(waiting)
            .align(Align::Center, Align::Center)
    ]
    .min_size(tiles.icon, tiles.icon)
    .radius(tiles.icon / 2.0);
    if on { round.lit() } else { round.control(true) }.animate(TILE_TURN)
}

fn plate(tiles: Tiles, tile: View<Message>, tinted: bool) -> View<Message> {
    let tile = tile.min_size(0.0, tiles.height).radius(tiles.height / 2.0);
    if tinted {
        tile.tile_on()
    } else {
        tile.control(true)
    }
}

pub(super) struct Switchable<'a> {
    pub(super) tinted: bool,
    pub(super) icon: &'a str,
    pub(super) title: String,
    pub(super) subtitle: String,
    pub(super) on: bool,
    pub(super) waiting: bool,
}

pub(super) fn switch_tile(
    tiles: Tiles,
    shown: &Switchable,
    size: Size,
    switched: Message,
    opened: Message,
) -> View<Message> {
    if size == Size::Small {
        return small_tile(tiles, shown.icon, shown.on, shown.waiting)
            .tooltip(shown.title.clone())
            .on_press(switched)
            .haptic(Haptic::Control);
    }
    let inset = tiles.icon_inset();
    let round = round_icon(tiles, shown.icon, shown.on, shown.waiting)
        .press_scale()
        .tooltip(shown.title.clone())
        .on_press(switched)
        .haptic(Haptic::Control)
        .margin(Insets {
            top: inset,
            right: 0.0,
            bottom: inset,
            left: inset,
        })
        .align(Align::Start, Align::Center);
    plate(
        tiles,
        overlay![row![
            round,
            titled(&shown.title, Some(&shown.subtitle)).margin(OPENER_SIDES),
        ]],
        shown.on && shown.tinted,
    )
    .on_press(opened)
}

fn short_name(id: &str) -> Option<String> {
    match id {
        "keep-awake" => Some(gettext("Screen On")),
        AUTO_BRIGHTNESS => Some(gettext("Auto Brightness")),
        "performance-overlay" => Some(gettext("Perf. Overlay")),
        _ => None,
    }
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
        .expand_width()
        .align(Align::Fill, Align::Center)
        .into()
}

fn whole(count: u32) -> usize {
    usize::try_from(count).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use meridian_config::groups::ControlCenter;

    use crate::control_center::layout::{self, Size};

    #[test]
    fn the_default_ends_its_first_page_with_the_sliders() {
        let default = layout::read(ControlCenter::default().layout);
        let sizes: Vec<Size> = default.iter().map(|&(_, size)| size).collect();
        let cells = layout::pack(&sizes, 4);
        for id in ["display", "sound"] {
            let at = default
                .iter()
                .position(|(kept, _)| *kept == id)
                .expect("a slider in the default");
            assert_eq!((cells[at].page, cells[at].row), (0, 3), "{id}");
        }
    }
}
