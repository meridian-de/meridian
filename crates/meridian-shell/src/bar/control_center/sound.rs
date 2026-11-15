//! The brightness and the volume: their sliders on the card, one for every
//! display while they are not kept at the same brightness; the output and
//! the input chosen from pages of their own, each app's volume under the
//! outputs; and the keys that set them, shown on the OSD while the card is
//! closed.

use std::rc::Rc;

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Insets, SMALL_FONT, View, Widget, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook,
    WidgetMaterial, card_slider, column, gio_icon, icon, label, overlay, paint, row, style::Style,
    symbol,
};

use super::{
    Event, Page,
    controls::Tiles,
    parts::{SYMBOL, choice, heading, page},
};
use crate::{
    bar::{Bars, Message},
    control_center::bus,
};

pub(super) const STEP: f64 = 0.05;
const LOUDER: f64 = 1.5;
const KEY_HOLD_USEC: i64 = 1_000_000;
const TILE_SIDES: Insets = Insets {
    top: 5.0,
    right: 9.0,
    bottom: 5.0,
    left: 9.0,
};
pub(super) const ROW_SPACING: f32 = 5.0;
const SLIDER_ICON: f32 = 28.0;
const SLIDER_SYMBOL: f32 = 18.0;
const APP_ICON: f32 = 24.0;
const APP_SIDES: Insets = Insets {
    top: 0.0,
    right: 16.0,
    bottom: 0.0,
    left: 16.0,
};

type Displays = Vec<(String, f64, bool)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::bar) enum Slider {
    Brightness,
    Display(String),
    Volume,
    Input,
    Peak(String),
    App(u32),
}

type Playing = (u32, String, String, String, f64, bool, String);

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
                settings.has_key("same-brightness") && settings.boolean("same-brightness")
            })
    }

    pub(super) fn top_volume(&self) -> f64 {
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

    pub(super) fn slid(&self, slider: &Slider, set: f64) -> f64 {
        match &self.center.held {
            Some((held, value)) if held == slider => *value,
            _ => set,
        }
    }

    fn slider(&self, slider: Slider, value: f64, top: f64) -> View<Message> {
        let held = self
            .center
            .held
            .as_ref()
            .is_some_and(|(held, _)| *held == slider);
        let (slid, turned) = (slider.clone(), slider);
        #[expect(clippy::cast_possible_truncation, reason = "levels are near 0 and 1")]
        card_slider(value as f32, top as f32, held, move |value, held| {
            Message::Center(Event::Slide(slid.clone(), f64::from(value), held))
        })
        .expand_width()
        .on_wheel(move |_, dy| Message::Center(Event::Wheel(turned.clone(), dy)))
    }

    pub(super) fn display_view(&self) -> View<Message> {
        let slider_row = |symbol: View<Message>, slider: View<Message>| {
            row![
                symbol
                    .min_size(SLIDER_ICON, SLIDER_ICON)
                    .align(Align::Center, Align::Center),
                slider,
            ]
            .spacing(ROW_SPACING)
        };
        let bright = |slider: View<Message>| {
            slider_row(
                icon("display-brightness-symbolic", SLIDER_SYMBOL).into(),
                slider,
            )
        };
        let named = |name: &str| {
            label(self.display_title(name))
                .font(SMALL_FONT)
                .ellipsize()
                .align(Align::Start, Align::Center)
        };
        let mut rows: Vec<View<Message>> = Vec::new();
        if let Some((level, displays)) = self.brightness() {
            if displays.len() > 1 && !self.same_brightness() {
                rows.extend(displays.iter().flat_map(|(name, level, _)| {
                    let slider = Slider::Display(name.clone());
                    let value = self.slid(&slider, *level);
                    [
                        named(name).into(),
                        bright(self.slider(slider, value, 1.0)).into(),
                    ]
                }));
            } else {
                let value = self.slid(&Slider::Brightness, level);
                rows.push(bright(self.slider(Slider::Brightness, value, 1.0)).into());
            }
        }
        let peaks = self.peaks();
        for (name, level) in &peaks {
            if peaks.len() > 1 {
                rows.push(named(name).into());
            }
            let title = self.peak_title(name, peaks.len());
            let slider = Slider::Peak(name.clone());
            let value = self.slid(&slider, *level);
            rows.push(
                slider_row(
                    icon("display-hdr-symbolic", SLIDER_SYMBOL)
                        .tooltip(title.clone())
                        .into(),
                    self.slider(slider, value, 1.0).accessible_name(title),
                )
                .into(),
            );
        }
        slider_tile(self.tiles(), rows)
    }

    pub(super) fn display_title(&self, connector: &str) -> String {
        self.outputs
            .iter()
            .find(|output| output.name == connector && !output.description.is_empty())
            .map_or_else(|| connector.to_owned(), |output| output.description.clone())
    }

    pub(super) fn sound_view(&self) -> View<Message> {
        let Some((volume, silent)) = self.center.volume() else {
            return slider_tile(self.tiles(), Vec::new());
        };
        let audio = self.center.services.audio.as_ref();
        let mut volume_row = self.output_controls(volume, silent);
        let outputs: Vec<(String, String)> = bus::cached(audio, "Outputs").unwrap_or_default();
        // The page of the outputs has each app's volume too.
        if outputs.len() > 1 || !self.playing().is_empty() {
            volume_row.push(slider_button(
                "go-next-symbolic",
                gettext("Sound Output"),
                Event::Open(Page::Outputs),
            ));
        }
        let mut rows: Vec<View<Message>> = vec![row(volume_row).spacing(ROW_SPACING).into()];
        let recording: Vec<String> =
            bus::cached(self.center.services.privacy.as_ref(), "Recording").unwrap_or_default();
        if bus::flag(audio, "HasInput") && !recording.is_empty() {
            let mut input_row = self.input_controls();
            let inputs: Vec<(String, String)> = bus::cached(audio, "Inputs").unwrap_or_default();
            if inputs.len() > 1 {
                input_row.push(slider_button(
                    "go-next-symbolic",
                    gettext("Sound Input"),
                    Event::Open(Page::Inputs),
                ));
            }
            rows.push(row(input_row).spacing(ROW_SPACING).into());
        }
        slider_tile(self.tiles(), rows)
    }

    pub(super) fn output_controls(&self, volume: f64, silent: bool) -> Vec<View<Message>> {
        let top = self.top_volume().max(volume);
        let shown = self.slid(&Slider::Volume, if silent { 0.0 } else { volume });
        vec![
            slider_button(
                volume_icon(volume, silent),
                if silent {
                    gettext("Unmute")
                } else {
                    gettext("Mute")
                },
                Event::Mute,
            ),
            self.slider(Slider::Volume, shown, top),
        ]
    }

    pub(super) fn input_controls(&self) -> Vec<View<Message>> {
        let audio = self.center.services.audio.as_ref();
        let muted = bus::flag(audio, "InputMuted");
        let level: f64 = bus::cached(audio, "InputVolume").unwrap_or_default();
        let silent = muted || level <= 0.0;
        let shown = self.slid(&Slider::Input, if silent { 0.0 } else { level });
        vec![
            slider_button(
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
            self.slider(Slider::Input, shown, 1.0),
        ]
    }

    fn playing(&self) -> Vec<Playing> {
        bus::cached(self.center.services.audio.as_ref(), "Streams").unwrap_or_default()
    }

    pub(super) fn app_levels(&self) -> Vec<View<Message>> {
        let playing = self.playing();
        if playing.is_empty() {
            return Vec::new();
        }
        let top = self.top_volume();
        let rows = playing
            .into_iter()
            .map(|(id, name, icon_name, app_id, volume, ..)| {
                let entry = self.shell.apps.for_app_id(&app_id);
                let face = match entry.as_ref().and_then(gio::prelude::AppInfoExt::icon) {
                    Some(app_icon) => gio_icon(&app_icon, APP_ICON),
                    None if !icon_name.is_empty() => icon(&icon_name, APP_ICON).into(),
                    None => icon("audio-x-generic-symbolic", APP_ICON).into(),
                };
                let slider = Slider::App(id);
                let value = self.slid(&slider, volume);
                row![
                    face.min_size(APP_ICON, APP_ICON)
                        .align(Align::Center, Align::Center),
                    column![
                        label(name)
                            .font(SMALL_FONT)
                            .ellipsize()
                            .align(Align::Start, Align::Center),
                        self.slider(slider, value, top.max(volume)),
                    ]
                    .expand_width(),
                ]
                .spacing(ROW_SPACING)
                .margin(APP_SIDES)
                .key(("app", id))
                .into()
            });
        std::iter::once(heading(&gettext("Apps"), None))
            .chain(rows)
            .collect()
    }

    pub(super) fn devices_page(&self, style: &Style, inputs: bool) -> View<Message> {
        let title = if inputs {
            gettext("Sound Input")
        } else {
            gettext("Sound Output")
        };
        let mut choices = self.device_choices(style, inputs);
        if !inputs {
            choices.extend(self.app_levels());
        }
        page(&title, None, Message::Center(Event::Back), choices)
    }

    pub(super) fn device_choices(&self, style: &Style, inputs: bool) -> Vec<View<Message>> {
        let audio = self.center.services.audio.as_ref();
        let (listed, chosen, icon) = if inputs {
            ("Inputs", "DefaultInput", "audio-input-microphone-symbolic")
        } else {
            ("Outputs", "DefaultOutput", "audio-speakers-symbolic")
        };
        let devices: Vec<(String, String)> = bus::cached(audio, listed).unwrap_or_default();
        let chosen: String = bus::cached(audio, chosen).unwrap_or_default();
        devices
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
            .collect()
    }

    pub(super) fn slide(&mut self, slider: Slider, value: f64, held: bool) {
        self.set_slider(&slider, value);
        self.center.held = held.then_some((slider, value));
    }

    pub(super) fn wheel(&mut self, slider: &Slider, notches: f32) {
        let services = &self.center.services;
        let step = -f64::from(notches) * STEP;
        let (current, top) = match slider {
            Slider::Brightness => {
                if let Some(backlight) = &services.backlight {
                    bus::call(backlight, "StepBrightness", Some((step,).to_variant()));
                }
                return;
            }
            Slider::Display(name) => {
                if let Some(backlight) = &services.backlight {
                    bus::call(
                        backlight,
                        "StepDisplayBrightness",
                        Some((name.as_str(), step).to_variant()),
                    );
                }
                return;
            }
            Slider::Volume => (
                bus::level(services.audio.as_ref(), "Volume"),
                self.top_volume(),
            ),
            Slider::Input => (bus::level(services.audio.as_ref(), "InputVolume"), 1.0),
            Slider::App(id) => {
                let playing = self.playing();
                let found = playing.iter().find(|playing| playing.0 == *id);
                (found.map_or(0.0, |playing| playing.4), self.top_volume())
            }
            Slider::Peak(name) => {
                let peaks = self.peaks();
                let level = peaks.iter().find(|(peaked, _)| peaked == name);
                (level.map_or(0.0, |(_, level)| *level), 1.0)
            }
        };
        let value = (current + step).clamp(0.0, top.max(current));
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
            Slider::App(id) => (
                services.audio.as_ref(),
                "SetStreamVolume",
                (*id, value).to_variant(),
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

    fn show_volume(&mut self, level: f64, silent: bool, top: f64) {
        if self.center_open() || self.sound_card_open() {
            return;
        }
        if let Some(phone) = crate::mobile::display(&self.outputs) {
            let output = phone.name.clone();
            self.show_edge_volume(output);
        } else {
            self.center
                .osd
                .show(volume_icon(level, silent), Some((level, top)));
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

    fn key_mute(&mut self) {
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
        self.show_volume(
            if muted { 0.0 } else { level },
            muted || level <= 0.0,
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
        self.show_volume(level, level <= 0.0, top.max(level));
    }

    fn step_brightness(&self, step: f64) {
        let Some(backlight) = self.center.services.backlight.clone().filter(|backlight| {
            bus::owned(Some(backlight)) && bus::flag(Some(backlight), "Available")
        }) else {
            return;
        };
        let osd = (!self.center_open()).then(|| Rc::clone(&self.center.osd));
        glib::spawn_future_local(async move {
            let stepped = backlight
                .call_future(
                    "StepBrightness",
                    Some(&(step,).to_variant()),
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await;
            match stepped {
                Ok(reply) => {
                    if let (Some(osd), Some((level,))) = (osd, reply.get::<(f64,)>()) {
                        osd.show("display-brightness-symbolic", Some((level, 1.0)));
                    }
                }
                Err(error) => tracing::warn!("the brightness was not stepped: {error}"),
            }
        });
    }
}

pub(super) fn slider_tile(tiles: Tiles, rows: Vec<View<Message>>) -> View<Message> {
    overlay![
        column(rows)
            .margin(TILE_SIDES)
            .align(Align::Fill, Align::Center)
    ]
    .min_size(0.0, tiles.height)
    .radius(tiles.height / 2.0)
    .background(paint::GLASS_CONTROL)
    .inset()
}

fn slider_button(name: &str, tooltip: String, pressed: Event) -> View<Message> {
    let size = if name == "go-next-symbolic" {
        SYMBOL
    } else {
        SLIDER_SYMBOL
    };
    overlay![symbol(name, size).align(Align::Center, Align::Center)]
        .min_size(SLIDER_ICON, SLIDER_ICON)
        .radius(SLIDER_ICON / 2.0)
        .item_control(true)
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
