//! The brightness and the volume: their sliders on the card, one for every
//! display while they are not kept at the same brightness; the output and
//! the input chosen from pages of their own; and the keys that set them,
//! shown on the OSD while the card is closed.

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Paint, SMALL_FONT, Sides, View, card_slider, column, icon, label, overlay, row,
    style::Style, symbol,
};

use super::{
    Event, Page,
    parts::{SYMBOL, choice, page},
};
use crate::{
    bar::{Bars, Message},
    control_center::bus,
};

pub(super) const STEP: f64 = 0.05;
const LOUDER: f64 = 1.5;
const KEY_HOLD_USEC: i64 = 1_000_000;
const CARD_PADDING: Sides = Sides {
    top: 10.0,
    right: 14.0,
    bottom: 8.0,
    left: 14.0,
};
const CARD_RADIUS: f32 = 24.0;
const CARD_SPACING: f32 = 2.0;
const ROW_SPACING: f32 = 6.0;
const TITLE_FONT: &str = "Adwaita Sans Bold 11";
const SLIDER_ICON: f32 = 32.0;
const DIM_ICON: f32 = 12.0;
const DIM: f32 = 0.55;
/// How wide a level written after its slider on the shelf is.
const LEVEL_WIDTH: f32 = 40.0;

type Displays = Vec<(String, f64, bool)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::bar) enum Slider {
    Brightness,
    Display(String),
    Volume,
    Input,
    Peak(String),
}

#[derive(Default)]
pub(super) struct KeyStep {
    level: f64,
    at: i64,
    known: Vec<f64>,
}

impl KeyStep {
    fn stepped(&mut self, now: i64, current: f64, step: f64, most: f64) -> f64 {
        let catching_up = now - self.at < KEY_HOLD_USEC
            && self
                .known
                .iter()
                .any(|known| (known - current).abs() < 1e-3);
        let from = if catching_up {
            self.level
        } else {
            self.known = vec![current];
            current
        };
        let level = (from + step).clamp(0.0, most.max(from));
        self.level = level;
        self.at = now;
        self.known.push(level);
        level
    }
}

pub(super) fn volume_icon(level: f64, silent: bool) -> &'static str {
    if silent {
        "audio-volume-muted-symbolic"
    } else if level < 0.34 {
        "audio-volume-low-symbolic"
    } else if level < 0.67 {
        "audio-volume-medium-symbolic"
    } else if level <= 1.0 {
        "audio-volume-high-symbolic"
    } else {
        "audio-volume-overamplified-symbolic"
    }
}

impl Bars {
    pub(super) fn display_shows(&self) -> bool {
        self.brightness().is_some() || !self.peaks().is_empty()
    }

    fn peaks(&self) -> Vec<(String, f64)> {
        self.center
            .hdr
            .as_ref()
            .map(super::hdr::Hdr::peaks)
            .unwrap_or_default()
    }

    fn brightness(&self) -> Option<(f64, Displays)> {
        let backlight = self.center.services.backlight.as_ref();
        let level: f64 = bus::cached(backlight, "Brightness")?;
        (bus::owned(backlight) && bus::flag(backlight, "Available")).then(|| {
            (
                level,
                bus::cached(backlight, "Displays").unwrap_or_default(),
            )
        })
    }

    fn same_brightness(&self) -> bool {
        self.center
            .settings
            .displays
            .as_ref()
            .is_some_and(|settings| {
                crate::motion::has_key(settings, "same-brightness")
                    && settings.boolean("same-brightness")
            })
    }

    fn top_volume(&self) -> f64 {
        if self
            .center
            .settings
            .sound
            .as_ref()
            .is_some_and(|settings| settings.boolean("louder"))
        {
            LOUDER
        } else {
            1.0
        }
    }

    fn slid(&self, slider: &Slider, set: f64) -> f64 {
        match &self.center.held {
            Some((held, value)) if held == slider => *value,
            _ => set,
        }
    }

    fn slider(&self, style: &Style, slider: Slider, value: f64, top: f64) -> View<Message> {
        let held = self
            .center
            .held
            .as_ref()
            .is_some_and(|(held, _)| *held == slider);
        let (slid, turned) = (slider.clone(), slider);
        #[expect(clippy::cast_possible_truncation, reason = "levels are near 0 and 1")]
        card_slider(style, value as f32, top as f32, held, move |value, held| {
            Message::Center(Event::Slide(slid.clone(), f64::from(value), held))
        })
        .expand(true, false)
        .on_wheel(move |_, dy| Message::Center(Event::Wheel(turned.clone(), dy)))
    }

    pub(super) fn display_view(&self, style: &Style) -> View<Message> {
        let dim_and_bright = |slider: View<Message>| {
            row([
                icon("display-brightness-symbolic", DIM_ICON)
                    .least(SLIDER_ICON, SLIDER_ICON)
                    .align(Align::Center, Align::Center),
                slider,
                icon("display-brightness-symbolic", SYMBOL)
                    .least(SLIDER_ICON, SLIDER_ICON)
                    .align(Align::Center, Align::Center),
            ])
            .spacing(ROW_SPACING)
        };
        let titled = |title: String, slider: Slider, level: f64| {
            let value = self.slid(&slider, level);
            [
                label(title)
                    .font(SMALL_FONT)
                    .opacity(DIM)
                    .ellipsize()
                    .align(Align::Start, Align::Center),
                dim_and_bright(self.slider(style, slider, value, 1.0)),
            ]
        };
        let mut rows = Vec::new();
        if let Some((level, displays)) = self.brightness() {
            if displays.len() > 1 && !self.same_brightness() {
                rows.extend(displays.iter().flat_map(|(name, level, _)| {
                    titled(
                        self.display_title(name),
                        Slider::Display(name.clone()),
                        *level,
                    )
                }));
            } else {
                let value = self.slid(&Slider::Brightness, level);
                rows.push(dim_and_bright(self.slider(
                    style,
                    Slider::Brightness,
                    value,
                    1.0,
                )));
            }
        }
        let peaks = self.peaks();
        rows.extend(peaks.iter().flat_map(|(name, level)| {
            titled(
                self.peak_title(name, peaks.len()),
                Slider::Peak(name.clone()),
                *level,
            )
        }));
        slider_card(style, &gettext("Display"), rows)
    }

    pub(super) fn display_title(&self, connector: &str) -> String {
        self.outputs
            .iter()
            .find(|output| output.name == connector && !output.description.is_empty())
            .map_or_else(|| connector.to_owned(), |output| output.description.clone())
    }

    pub(super) fn sound_view(&self, style: &Style) -> View<Message> {
        let Some((volume, silent)) = self.center.volume() else {
            return slider_card(style, &gettext("Sound"), Vec::new());
        };
        let audio = self.center.services.audio.as_ref();
        let top = self.top_volume().max(volume);
        let shown = self.slid(&Slider::Volume, if silent { 0.0 } else { volume });
        let mut volume_row = vec![
            slider_button(
                style,
                volume_icon(volume, silent),
                if silent {
                    gettext("Unmute")
                } else {
                    gettext("Mute")
                },
                Event::Mute,
            ),
            self.slider(style, Slider::Volume, shown, top),
        ];
        let outputs: Vec<(String, String)> = bus::cached(audio, "Outputs").unwrap_or_default();
        if outputs.len() > 1 {
            volume_row.push(
                slider_button(
                    style,
                    "audio-speakers-symbolic",
                    gettext("Sound Output"),
                    Event::Open(Page::Outputs),
                )
                .on_placed(|placed| Message::Center(Event::OpenerPlaced(Page::Outputs, placed))),
            );
        }
        let mut rows = vec![row(volume_row).spacing(ROW_SPACING)];
        let recording: Vec<String> =
            bus::cached(self.center.services.privacy.as_ref(), "Recording").unwrap_or_default();
        if bus::flag(audio, "HasInput") && !recording.is_empty() {
            let muted = bus::flag(audio, "InputMuted");
            let level: f64 = bus::cached(audio, "InputVolume").unwrap_or_default();
            let silent = muted || level <= 0.0;
            let shown = self.slid(&Slider::Input, if silent { 0.0 } else { level });
            let mut input_row = vec![
                slider_button(
                    style,
                    if silent {
                        "microphone-disabled-symbolic"
                    } else {
                        "audio-input-microphone-symbolic"
                    },
                    if silent {
                        gettext("Unmute")
                    } else {
                        gettext("Mute")
                    },
                    Event::InputMute,
                ),
                self.slider(style, Slider::Input, shown, 1.0),
            ];
            let inputs: Vec<(String, String)> = bus::cached(audio, "Inputs").unwrap_or_default();
            if inputs.len() > 1 {
                input_row.push(
                    slider_button(
                        style,
                        "audio-input-microphone-symbolic",
                        gettext("Sound Input"),
                        Event::Open(Page::Inputs),
                    )
                    .on_placed(|placed| Message::Center(Event::OpenerPlaced(Page::Inputs, placed))),
                );
            }
            rows.push(row(input_row).spacing(ROW_SPACING));
        }
        slider_card(style, &gettext("Sound"), rows)
    }

    pub(super) fn shelf_levels(
        &self,
        style: &Style,
        display: bool,
        sound: bool,
    ) -> Vec<View<Message>> {
        let mut rows = Vec::new();
        if display {
            rows.extend(self.shelf_display(style));
        }
        if sound {
            rows.extend(self.shelf_sound(style));
        }
        rows.into_iter()
            .map(|level| level.spacing(ROW_SPACING))
            .collect()
    }

    fn shelf_display(&self, style: &Style) -> Vec<View<Message>> {
        let bright = || {
            icon("display-brightness-symbolic", SYMBOL)
                .least(SLIDER_ICON, SLIDER_ICON)
                .align(Align::Center, Align::Center)
        };
        let mut rows = Vec::new();
        if let Some((level, displays)) = self.brightness() {
            if displays.len() > 1 && !self.same_brightness() {
                rows.extend(displays.iter().map(|(name, level, _)| {
                    let slider = Slider::Display(name.clone());
                    row(self.level_row(style, bright(), slider, *level, 1.0))
                        .tooltip(self.display_title(name))
                }));
            } else {
                rows.push(row(self.level_row(
                    style,
                    bright(),
                    Slider::Brightness,
                    level,
                    1.0,
                )));
            }
        }
        let peaks = self.peaks();
        rows.extend(peaks.iter().map(|(name, level)| {
            let slider = Slider::Peak(name.clone());
            row(self.level_row(style, bright(), slider, *level, 1.0))
                .tooltip(self.peak_title(name, peaks.len()))
        }));
        rows
    }

    fn shelf_sound(&self, style: &Style) -> Vec<View<Message>> {
        let Some((volume, silent)) = self.center.volume() else {
            return Vec::new();
        };
        let audio = self.center.services.audio.as_ref();
        let mute = |silent: bool| {
            if silent {
                gettext("Unmute")
            } else {
                gettext("Mute")
            }
        };
        let mut parts = self.level_row(
            style,
            slider_button(
                style,
                volume_icon(volume, silent),
                mute(silent),
                Event::Mute,
            ),
            Slider::Volume,
            if silent { 0.0 } else { volume },
            self.top_volume().max(volume),
        );
        let outputs: Vec<(String, String)> = bus::cached(audio, "Outputs").unwrap_or_default();
        if outputs.len() > 1 {
            parts.push(
                slider_button(
                    style,
                    "audio-speakers-symbolic",
                    gettext("Sound Output"),
                    Event::Open(Page::Outputs),
                )
                .on_placed(|placed| Message::Center(Event::OpenerPlaced(Page::Outputs, placed))),
            );
        }
        let mut rows = vec![row(parts)];
        let recording: Vec<String> =
            bus::cached(self.center.services.privacy.as_ref(), "Recording").unwrap_or_default();
        if bus::flag(audio, "HasInput") && !recording.is_empty() {
            let level: f64 = bus::cached(audio, "InputVolume").unwrap_or_default();
            let silent = bus::flag(audio, "InputMuted") || level <= 0.0;
            let icon = if silent {
                "microphone-disabled-symbolic"
            } else {
                "audio-input-microphone-symbolic"
            };
            let mut parts = self.level_row(
                style,
                slider_button(style, icon, mute(silent), Event::InputMute),
                Slider::Input,
                if silent { 0.0 } else { level },
                1.0,
            );
            let inputs: Vec<(String, String)> = bus::cached(audio, "Inputs").unwrap_or_default();
            if inputs.len() > 1 {
                parts.push(
                    slider_button(
                        style,
                        "audio-input-microphone-symbolic",
                        gettext("Sound Input"),
                        Event::Open(Page::Inputs),
                    )
                    .on_placed(|placed| Message::Center(Event::OpenerPlaced(Page::Inputs, placed))),
                );
            }
            rows.push(row(parts));
        }
        rows
    }

    fn level_row(
        &self,
        style: &Style,
        lead: View<Message>,
        slider: Slider,
        set: f64,
        top: f64,
    ) -> Vec<View<Message>> {
        let value = self.slid(&slider, set);
        vec![
            lead,
            self.slider(style, slider, value, top),
            overlay([label(super::percent(value * 100.0))
                .font(SMALL_FONT)
                .opacity(DIM)
                .align(Align::End, Align::Center)])
            .least(LEVEL_WIDTH, 0.0)
            .align(Align::End, Align::Center),
        ]
    }

    pub(super) fn devices_page(&self, style: &Style, inputs: bool) -> View<Message> {
        let audio = self.center.services.audio.as_ref();
        let (title, listed, chosen, icon) = if inputs {
            (
                gettext("Sound Input"),
                "Inputs",
                "DefaultInput",
                "audio-input-microphone-symbolic",
            )
        } else {
            (
                gettext("Sound Output"),
                "Outputs",
                "DefaultOutput",
                "audio-speakers-symbolic",
            )
        };
        let devices: Vec<(String, String)> = bus::cached(audio, listed).unwrap_or_default();
        let chosen: String = bus::cached(audio, chosen).unwrap_or_default();
        let choices = devices
            .into_iter()
            .map(|(name, description)| {
                let checked = name == chosen;
                let event = if inputs {
                    Event::Input(name)
                } else {
                    Event::Output(name)
                };
                choice(
                    style,
                    Some(icon),
                    &description,
                    checked,
                    Message::Center(event),
                )
            })
            .collect();
        page(style, &title, None, Message::Center(Event::Back), choices)
    }

    pub(super) fn slide(&mut self, slider: Slider, value: f64, held: bool) {
        self.set_slider(&slider, value);
        self.center.held = held.then_some((slider, value));
    }

    pub(super) fn wheel(&mut self, slider: &Slider, notches: f32) {
        let services = &self.center.services;
        let (current, top) = match slider {
            Slider::Brightness => (bus::level(services.backlight.as_ref(), "Brightness"), 1.0),
            Slider::Display(name) => {
                let displays: Displays =
                    bus::cached(services.backlight.as_ref(), "Displays").unwrap_or_default();
                let level = displays
                    .iter()
                    .find(|(display, _, _)| display == name)
                    .map_or(0.0, |(_, level, _)| *level);
                (level, 1.0)
            }
            Slider::Volume => (
                bus::level(services.audio.as_ref(), "Volume"),
                self.top_volume(),
            ),
            Slider::Input => (bus::level(services.audio.as_ref(), "InputVolume"), 1.0),
            Slider::Peak(name) => {
                let peaks = self.peaks();
                let level = peaks.iter().find(|(peaked, _)| peaked == name);
                (level.map_or(0.0, |(_, level)| *level), 1.0)
            }
        };
        let value = (current - f64::from(notches) * STEP).clamp(0.0, top.max(current));
        self.set_slider(slider, value);
    }

    fn set_slider(&self, slider: &Slider, value: f64) {
        let services = &self.center.services;
        let (proxy, method, parameters) = match slider {
            Slider::Brightness => (
                services.backlight.as_ref(),
                "SetBrightness",
                (value,).to_variant(),
            ),
            Slider::Display(name) => (
                services.backlight.as_ref(),
                "SetDisplayBrightness",
                (name.as_str(), value).to_variant(),
            ),
            Slider::Volume => (services.audio.as_ref(), "SetVolume", (value,).to_variant()),
            Slider::Input => (
                services.audio.as_ref(),
                "SetInputVolume",
                (value,).to_variant(),
            ),
            Slider::Peak(name) => {
                if let Some(hdr) = &self.center.hdr {
                    hdr.set_peak(name, value);
                }
                return;
            }
        };
        if let Some(proxy) = proxy {
            bus::call(proxy, method, Some(parameters));
        }
    }

    pub(super) fn toggle_mute(&self, input: bool) {
        if let Some(audio) = &self.center.services.audio {
            let property = if input { "InputMuted" } else { "Muted" };
            let method = if input { "SetInputMuted" } else { "SetMuted" };
            let muted = bus::flag(Some(audio), property);
            bus::call(audio, method, Some((!muted,).to_variant()));
        }
    }

    pub(super) fn choose_device(&self, name: &str, input: bool) {
        if let Some(audio) = &self.center.services.audio {
            let method = if input {
                "SetDefaultInput"
            } else {
                "SetDefaultOutput"
            };
            bus::call(audio, method, Some((name,).to_variant()));
        }
    }

    pub(in crate::bar) fn center_open(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| meridian_applets::kind(&open.instance) == "control-center")
    }

    pub(in crate::bar) fn show_level(&self, icon: &str, level: f64, top: f64) {
        if !self.center_open() {
            self.center.osd.show(icon, Some((level, top)));
        }
    }

    pub(in crate::bar) fn run_key(&mut self, action: &str) {
        match action {
            "volume-up" => self.step_volume(self.key_volume_step()),
            "volume-down" => self.step_volume(-self.key_volume_step()),
            "volume-mute" => self.key_mute(),
            "mic-mute" => self.key_input_mute(),
            "brightness-up" => self.step_brightness(STEP),
            "brightness-down" => self.step_brightness(-STEP),
            "play-pause" => self.shell.media.call("PlayPause"),
            "next-track" => self.shell.media.call("Next"),
            "previous-track" => self.shell.media.call("Previous"),
            _ => {}
        }
    }

    fn key_volume_step(&self) -> f64 {
        self.center
            .settings
            .sound
            .as_ref()
            .map_or(STEP, |settings| {
                f64::from(settings.int("volume-step")) / 100.0
            })
    }

    fn key_mute(&self) {
        let Some(audio) = self
            .center
            .services
            .audio
            .as_ref()
            .filter(|audio| bus::owned(Some(audio)))
        else {
            return;
        };
        let muted = !bus::flag(Some(audio), "Muted");
        bus::call(audio, "SetMuted", Some((muted,).to_variant()));
        let level = bus::level(Some(audio), "Volume");
        self.show_level(
            volume_icon(level, muted || level <= 0.0),
            if muted { 0.0 } else { level },
            self.top_volume().max(level),
        );
    }

    fn key_input_mute(&self) {
        let Some(audio) = self
            .center
            .services
            .audio
            .as_ref()
            .filter(|audio| bus::owned(Some(audio)) && bus::flag(Some(audio), "HasInput"))
        else {
            return;
        };
        let muted = !bus::flag(Some(audio), "InputMuted");
        bus::call(audio, "SetInputMuted", Some((muted,).to_variant()));
        self.center.osd.show(
            if muted {
                "microphone-disabled-symbolic"
            } else {
                "audio-input-microphone-symbolic"
            },
            None,
        );
    }

    fn step_volume(&mut self, step: f64) {
        let top = self.top_volume();
        let center = &mut self.center;
        let Some(audio) = center
            .services
            .audio
            .clone()
            .filter(|audio| bus::owned(Some(audio)) && bus::flag(Some(audio), "Available"))
        else {
            return;
        };
        let level = center.key_volume.stepped(
            glib::monotonic_time(),
            bus::level(Some(&audio), "Volume"),
            step,
            top,
        );
        bus::call(&audio, "SetVolume", Some((level,).to_variant()));
        // After the volume set, so that it is heard at the new volume.
        bus::call(
            &audio,
            "PlayIfQuiet",
            Some(("audio-volume-change",).to_variant()),
        );
        self.show_level(volume_icon(level, level <= 0.0), level, top.max(level));
    }

    fn step_brightness(&mut self, step: f64) {
        let center = &mut self.center;
        let Some(backlight) = center.services.backlight.clone().filter(|backlight| {
            bus::owned(Some(backlight)) && bus::flag(Some(backlight), "Available")
        }) else {
            return;
        };
        let level = center
            .key_brightness
            .stepped(
                glib::monotonic_time(),
                bus::level(Some(&backlight), "Brightness"),
                step,
                1.0,
            )
            .min(1.0);
        bus::call(&backlight, "SetBrightness", Some((level,).to_variant()));
        self.show_level("display-brightness-symbolic", level, 1.0);
    }
}

fn slider_card(style: &Style, title: &str, rows: Vec<View<Message>>) -> View<Message> {
    let mut lines = vec![
        label(title)
            .font(TITLE_FONT)
            .ellipsize()
            .align(Align::Start, Align::Center),
    ];
    lines.extend(rows);
    overlay([column(lines).spacing(CARD_SPACING).margin(CARD_PADDING)])
        .radius(CARD_RADIUS)
        .fill(Paint::Current(style.controls(style.glass).fill))
        .inset(style)
}

fn slider_button(style: &Style, name: &str, tooltip: String, pressed: Event) -> View<Message> {
    overlay([symbol(name, SYMBOL).align(Align::Center, Align::Center)])
        .least(SLIDER_ICON, SLIDER_ICON)
        .radius(SLIDER_ICON / 2.0)
        .item_control(style, true)
        .tooltip(tooltip)
        .on_press(Message::Center(pressed))
        .align(Align::Start, Align::Center)
}

#[cfg(test)]
mod tests {
    use super::KeyStep;

    #[test]
    fn a_held_key_steps_on_from_what_it_set() {
        let mut last = KeyStep::default();
        assert!((last.stepped(10_000_000, 0.5, 0.05, 1.0) - 0.55).abs() < 1e-9);
        // The service has not caught up yet.
        assert!((last.stepped(10_100_000, 0.5, 0.05, 1.0) - 0.6).abs() < 1e-9);
        // Let go for long, it starts from what the service says.
        assert!((last.stepped(20_000_000, 0.3, 0.05, 1.0) - 0.35).abs() < 1e-9);
    }

    #[test]
    fn a_key_steps_on_from_a_level_set_elsewhere_meanwhile() {
        let mut last = KeyStep::default();
        assert!((last.stepped(10_000_000, 0.1, -0.05, 1.0) - 0.05).abs() < 1e-9);
        // Caught up with the key, then turned up with the slider, all
        // within the moment a held key would take.
        assert!((last.stepped(10_100_000, 0.8, -0.05, 1.0) - 0.75).abs() < 1e-9);
    }

    #[test]
    fn keys_go_no_louder_than_normal_unless_it_already_is() {
        let mut last = KeyStep::default();
        assert!((last.stepped(10_000_000, 0.98, 0.05, 1.0) - 1.0).abs() < 1e-9);
        let mut last = KeyStep::default();
        assert!((last.stepped(10_000_000, 1.2, 0.05, 1.0) - 1.2).abs() < 1e-9);
        assert!((last.stepped(30_000_000, 0.02, -0.05, 1.0)).abs() < 1e-9);
    }
}
