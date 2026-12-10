//! The brightness and the volume: their sliders on the card, one for every
//! display while they are not kept at the same brightness; the output and
//! the input chosen from pages of their own, each app's volume under the
//! outputs; and the keys that set them, shown on the OSD while the card is
//! closed.

use meridian_locale::tr;
use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use meridian_config::groups;
use meridian_toolkit::{
    Align, View, Widget, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, column, icon,
    level_slider, overlay, style::Style, surface::WidgetMaterial, symbol,
};

use super::{
    Event, Page,
    controls::Tiles,
    parts::{SYMBOL, choice, heading, page},
};
use crate::{
    bar::{Bars, Message},
    config,
    control_center::{bus, osd::Sets},
};

pub(super) const STEP: f64 = 0.05;
const LOUDER: f64 = 1.5;
/// A key within this long of the last one steps on from what that one set.
const KEY_HOLD: Duration = Duration::from_secs(1);
/// A released slider keeps what it was slid to this long while its service
/// catches up over D-Bus.
const SLID_KEPT: Duration = Duration::from_millis(500);
const SLIDER_ICON: f32 = 28.0;
const SLIDER_SYMBOL: f32 = 18.0;
const APP_ICON: f32 = 24.0;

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

pub(super) struct HeldSlider {
    slider: Slider,
    value: f64,
    held: bool,
    at: Instant,
}

impl HeldSlider {
    fn new(slider: Slider, value: f64, held: bool, at: Instant) -> Self {
        Self {
            slider,
            value,
            held,
            at,
        }
    }

    fn shown(&self, slider: &Slider, now: Instant) -> Option<f64> {
        (self.slider == *slider
            && (self.held || now.saturating_duration_since(self.at) < SLID_KEPT))
            .then_some(self.value)
    }

    fn same_value(&self, slider: &Slider, value: f64) -> bool {
        self.held && self.slider == *slider && (self.value - value).abs() <= f64::EPSILON
    }

    fn settled(&self, now: Instant) -> bool {
        !self.held && now.saturating_duration_since(self.at) >= SLID_KEPT
    }
}

#[derive(Default)]
pub(super) struct KeyStep {
    level: f64,
    at: Option<Instant>,
    known: Vec<f64>,
}

impl KeyStep {
    fn stepped(&mut self, now: Instant, current: f64, step: f64, most: f64) -> f64 {
        let catching_up = self
            .at
            .is_some_and(|at| now.saturating_duration_since(at) < KEY_HOLD)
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
        self.at = Some(now);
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

    fn same_brightness() -> bool {
        config::get::<groups::Displays>().same_brightness
    }

    pub(super) fn top_volume() -> f64 {
        if config::get::<groups::Sound>().louder {
            LOUDER
        } else {
            1.0
        }
    }

    pub(super) fn slid(&self, slider: &Slider, set: f64) -> f64 {
        self.center
            .held
            .as_ref()
            .and_then(|held| held.shown(slider, Instant::now()))
            .unwrap_or(set)
    }

    fn level(
        slider: Slider,
        named: (View<Message>, String),
        end: Option<View<Message>>,
        (value, top): (f64, f64),
    ) -> View<Message> {
        let (slid, turned) = (slider.clone(), slider);
        let symbol = named.0.min_size(SLIDER_ICON, SLIDER_ICON);
        level_slider(
            (symbol, named.1),
            end,
            (value as f32, top as f32),
            super::controls::CARD_TILES.height,
            move |value, held| Message::Center(Event::Slide(slid.clone(), f64::from(value), held)),
        )
        .expand_width()
        .on_wheel(move |_, dy| Message::Center(Event::Wheel(turned.clone(), dy)))
    }

    pub(super) fn display_view(&self) -> View<Message> {
        let bright = || View::from(icon("display-brightness-symbolic", SLIDER_SYMBOL));
        let mut rows: Vec<View<Message>> = Vec::new();
        if let Some((level, displays)) = self.brightness() {
            if displays.len() > 1 && !Self::same_brightness() {
                rows.extend(displays.iter().map(|(name, level, _)| {
                    let slider = Slider::Display(name.clone());
                    let value = self.slid(&slider, *level);
                    let named = (bright(), self.display_title(name));
                    Self::level(slider, named, None, (value, 1.0))
                }));
            } else {
                let value = self.slid(&Slider::Brightness, level);
                let named = (bright(), tr!("brightness"));
                rows.push(Self::level(Slider::Brightness, named, None, (value, 1.0)));
            }
        }
        let peaks = self.peaks();
        for (name, level) in &peaks {
            let slider = Slider::Peak(name.clone());
            let value = self.slid(&slider, *level);
            let named = (
                icon("display-hdr-symbolic", SLIDER_SYMBOL).into(),
                self.peak_title(name, peaks.len()),
            );
            rows.push(Self::level(slider, named, None, (value, 1.0)));
        }
        slider_tile(super::controls::CARD_TILES, rows)
    }

    pub(super) fn display_title(&self, connector: &str) -> String {
        self.outputs
            .iter()
            .find(|output| output.name == connector && !output.description.is_empty())
            .map_or_else(|| connector.to_owned(), |output| output.description.clone())
    }

    pub(super) fn sound_view(&self) -> View<Message> {
        let Some((volume, silent)) = self.center.volume() else {
            return slider_tile(super::controls::CARD_TILES, Vec::new());
        };
        let audio = self.center.services.audio.as_ref();
        let outputs: Vec<(String, String)> = bus::cached(audio, "Outputs").unwrap_or_default();
        // The page of the outputs has each app's volume too.
        let more = (outputs.len() > 1 || !self.playing().is_empty()).then(|| {
            slider_button(
                "go-next-symbolic",
                tr!("sound-output"),
                Event::Open(Page::Outputs),
            )
        });
        let mut rows = vec![self.output_level(volume, silent, more)];
        let recording: Vec<String> =
            bus::cached(self.center.services.privacy.as_ref(), "Recording").unwrap_or_default();
        if bus::flag(audio, "HasInput") && !recording.is_empty() {
            let inputs: Vec<(String, String)> = bus::cached(audio, "Inputs").unwrap_or_default();
            let more = (inputs.len() > 1).then(|| {
                slider_button(
                    "go-next-symbolic",
                    tr!("sound-input"),
                    Event::Open(Page::Inputs),
                )
            });
            rows.push(self.input_level(more));
        }
        slider_tile(super::controls::CARD_TILES, rows)
    }

    fn audio_devices(&self, inputs: bool) -> (Vec<(String, String)>, String) {
        let audio = self.center.services.audio.as_ref();
        let (listed, chosen) = if inputs {
            ("Inputs", "DefaultInput")
        } else {
            ("Outputs", "DefaultOutput")
        };
        (
            bus::cached(audio, listed).unwrap_or_default(),
            bus::cached(audio, chosen).unwrap_or_default(),
        )
    }

    fn device_name(&self, inputs: bool, fallback: String) -> String {
        let (devices, chosen) = self.audio_devices(inputs);
        devices
            .into_iter()
            .find(|(name, description)| *name == chosen && !description.is_empty())
            .map_or(fallback, |(_, description)| description)
    }

    pub(super) fn output_level(
        &self,
        volume: f64,
        silent: bool,
        more: Option<View<Message>>,
    ) -> View<Message> {
        let shown = self.slid(&Slider::Volume, if silent { 0.0 } else { volume });
        let top = Self::top_volume().max(volume).max(shown);
        let mute = slider_button(
            volume_icon(shown, shown <= 0.0),
            if shown <= 0.0 {
                tr!("unmute")
            } else {
                tr!("mute")
            },
            Event::Mute,
        );
        let named = (mute, self.device_name(false, tr!("volume")));
        Self::level(Slider::Volume, named, more, (shown, top))
    }

    pub(super) fn input_level(&self, more: Option<View<Message>>) -> View<Message> {
        let audio = self.center.services.audio.as_ref();
        let muted = bus::flag(audio, "InputMuted");
        let level: f64 = bus::cached(audio, "InputVolume").unwrap_or_default();
        let silent = muted || level <= 0.0;
        let shown = self.slid(&Slider::Input, if silent { 0.0 } else { level });
        let mute = slider_button(
            if shown <= 0.0 {
                "microphone-disabled-symbolic"
            } else {
                "audio-input-microphone-symbolic"
            },
            if shown <= 0.0 {
                tr!("unmute")
            } else {
                tr!("mute")
            },
            Event::InputMute,
        );
        let named = (mute, self.device_name(true, tr!("input")));
        Self::level(Slider::Input, named, more, (shown, 1.0))
    }

    fn playing(&self) -> Vec<Playing> {
        bus::cached(self.center.services.audio.as_ref(), "Streams").unwrap_or_default()
    }

    pub(super) fn app_levels(&self) -> Vec<View<Message>> {
        let playing = self.playing();
        if playing.is_empty() {
            return Vec::new();
        }
        let top = Self::top_volume();
        let rows = playing
            .into_iter()
            .map(|(id, name, icon_name, app_id, volume, ..)| {
                let entry = self.shell.apps.for_app_id(&app_id);
                let face = match entry.as_ref().and_then(crate::apps::Face::of_app) {
                    Some(app_face) => app_face.view(APP_ICON),
                    None if !icon_name.is_empty() => icon(&icon_name, APP_ICON).into(),
                    None => icon("audio-x-generic-symbolic", APP_ICON).into(),
                };
                let slider = Slider::App(id);
                let value = self.slid(&slider, volume);
                let face = overlay![face.align(Align::Center, Align::Center)];
                Self::level(slider, (face.into(), name), None, (value, top.max(volume)))
                    .key(("app", id))
            });
        std::iter::once(heading(&tr!("apps"), None))
            .chain(rows)
            .collect()
    }

    pub(super) fn devices_page(&self, style: &Style, inputs: bool) -> View<Message> {
        let title = if inputs {
            tr!("sound-input")
        } else {
            tr!("sound-output")
        };
        let mut choices = self.device_choices(style, inputs);
        if !inputs {
            choices.extend(self.app_levels());
        }
        page(&title, None, Message::Center(Event::Back), choices)
    }

    pub(super) fn device_choices(&self, style: &Style, inputs: bool) -> Vec<View<Message>> {
        let icon = if inputs {
            "audio-input-microphone-symbolic"
        } else {
            "audio-speakers-symbolic"
        };
        let (devices, chosen) = self.audio_devices(inputs);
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
        let duplicate = self
            .center
            .held
            .as_ref()
            .is_some_and(|prev| prev.same_value(&slider, value));
        if !duplicate {
            self.set_slider(&slider, value);
        }
        self.center.held = Some(HeldSlider::new(slider, value, held, Instant::now()));
        self.center.held_settle = (!held).then(|| {
            self.sender
                .after(SLID_KEPT, Message::Center(Event::SliderSettled))
        });
    }

    pub(super) fn slider_settled(&mut self) {
        if self
            .center
            .held
            .as_ref()
            .is_some_and(|held| held.settled(Instant::now()))
        {
            self.center.held = None;
            self.center.held_settle = None;
        }
    }

    fn clear_held(&mut self, matches: impl FnOnce(&Slider) -> bool) {
        if self
            .center
            .held
            .as_ref()
            .is_some_and(|held| matches(&held.slider))
        {
            self.center.held = None;
            self.center.held_settle = None;
        }
    }

    pub(super) fn osd_slid(&mut self, sets: Sets, value: f64, held: bool) {
        match sets {
            Sets::Volume => {
                self.slide(Slider::Volume, value, held);
                if let Some(audio) = &self.center.services.audio
                    && value > 0.0
                    && bus::flag(Some(audio), "Muted")
                {
                    audio.call("SetMuted", (false,));
                }
                self.center
                    .osd
                    .set_icon(Sets::Volume, volume_icon(value, value <= 0.0));
            }
            Sets::Brightness => self.slide(Slider::Brightness, value, held),
        }
    }

    pub(super) fn wheel(&mut self, slider: &Slider, notches: f32) {
        let services = &self.center.services;
        let step = -f64::from(notches) * STEP;
        let (current, top) = match slider {
            Slider::Brightness => {
                if let Some(backlight) = &services.backlight {
                    backlight.call("StepBrightness", (step,));
                }
                self.clear_held(|held| held == slider);
                return;
            }
            Slider::Display(name) => {
                if let Some(backlight) = &services.backlight {
                    backlight.call("StepDisplayBrightness", (name.clone(), step));
                }
                self.clear_held(|held| held == slider);
                return;
            }
            Slider::Volume => (
                bus::level(services.audio.as_ref(), "Volume"),
                Self::top_volume(),
            ),
            Slider::Input => (bus::level(services.audio.as_ref(), "InputVolume"), 1.0),
            Slider::App(id) => {
                let playing = self.playing();
                let found = playing.iter().find(|playing| playing.0 == *id);
                (found.map_or(0.0, |playing| playing.4), Self::top_volume())
            }
            Slider::Peak(name) => {
                let peaks = self.peaks();
                let level = peaks.iter().find(|(peaked, _)| peaked == name);
                (level.map_or(0.0, |(_, level)| *level), 1.0)
            }
        };
        let from = self.slid(slider, current);
        let value = (from + step).clamp(0.0, top.max(from));
        self.clear_held(|held| held == slider);
        self.set_slider(slider, value);
    }

    fn set_slider(&self, slider: &Slider, value: f64) {
        let services = &self.center.services;
        let (backlight, audio) = (services.backlight.as_ref(), services.audio.as_ref());
        match slider {
            Slider::Brightness => {
                if let Some(backlight) = backlight {
                    backlight.call("SetBrightness", (value,));
                }
            }
            Slider::Display(name) => {
                if let Some(backlight) = backlight {
                    backlight.call("SetDisplayBrightness", (name.clone(), value));
                }
            }
            Slider::Volume | Slider::Input => {
                let method = if *slider == Slider::Volume {
                    "SetVolume"
                } else {
                    "SetInputVolume"
                };
                if let Some(audio) = audio {
                    audio.call(method, (value,));
                }
            }
            Slider::App(id) => {
                if let Some(audio) = audio {
                    audio.call("SetStreamVolume", (*id, value));
                }
            }
            Slider::Peak(name) => {
                if let Some(hdr) = &self.center.hdr {
                    hdr.set_peak(name, value);
                }
            }
        }
    }

    pub(super) fn toggle_mute(&mut self, input: bool) {
        let target = if input { Slider::Input } else { Slider::Volume };
        self.clear_held(|held| *held == target);
        if let Some(audio) = &self.center.services.audio {
            let property = if input { "InputMuted" } else { "Muted" };
            let method = if input { "SetInputMuted" } else { "SetMuted" };
            let muted = bus::flag(Some(audio), property);
            audio.call(method, (!muted,));
        }
    }

    pub(super) fn choose_device(&mut self, name: &str, input: bool) {
        let target = if input { Slider::Input } else { Slider::Volume };
        self.clear_held(|held| *held == target);
        if let Some(audio) = &self.center.services.audio {
            let method = if input {
                "SetDefaultInput"
            } else {
                "SetDefaultOutput"
            };
            audio.call(method, (name.to_owned(),));
        }
    }

    pub(in crate::bar) fn center_open(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| meridian_applets::kind(&open.instance) == "control-center")
    }

    pub(in crate::bar) fn show_level(&self, icon: &str, level: f64, top: f64) {
        if !self.center_open() {
            self.center
                .osd
                .show(icon, Some((level, top, Sets::Brightness)));
        }
    }

    fn show_volume(&mut self, level: f64, silent: bool, top: f64) {
        if self.center_open() {
            return;
        }
        self.center
            .osd
            .show(volume_icon(level, silent), Some((level, top, Sets::Volume)));
    }

    pub(in crate::bar) fn run_key(&mut self, action: &str) {
        match action {
            "volume-up" => self.step_volume(Self::key_volume_step()),
            "volume-down" => self.step_volume(-Self::key_volume_step()),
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

    fn key_volume_step() -> f64 {
        f64::from(config::get::<groups::Sound>().volume_step) / 100.0
    }

    fn key_mute(&mut self) {
        self.clear_held(|held| *held == Slider::Volume);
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
        audio.call("SetMuted", (muted,));
        let level = bus::level(Some(audio), "Volume");
        self.show_volume(
            if muted { 0.0 } else { level },
            muted || level <= 0.0,
            Self::top_volume().max(level),
        );
    }

    fn key_input_mute(&mut self) {
        self.clear_held(|held| *held == Slider::Input);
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
        audio.call("SetInputMuted", (muted,));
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
        let top = Self::top_volume();
        let Some(audio) = self
            .center
            .services
            .audio
            .clone()
            .filter(|audio| bus::owned(Some(audio)) && bus::flag(Some(audio), "Available"))
        else {
            return;
        };
        let current = self.slid(&Slider::Volume, bus::level(Some(&audio), "Volume"));
        self.clear_held(|held| *held == Slider::Volume);
        let level = self
            .center
            .key_volume
            .stepped(Instant::now(), current, step, top);
        audio.call("SetVolume", (level,));
        // After the volume set, so that it is heard at the new volume.
        audio.call("PlayIfQuiet", ("audio-volume-change",));
        self.show_volume(level, level <= 0.0, top.max(level));
    }

    fn step_brightness(&mut self, step: f64) {
        self.clear_held(|held| matches!(held, Slider::Brightness | Slider::Display(_)));
        let Some(backlight) = self.center.services.backlight.clone().filter(|backlight| {
            bus::owned(Some(backlight)) && bus::flag(Some(backlight), "Available")
        }) else {
            return;
        };
        let osd = (!self.center_open()).then(|| Rc::clone(&self.center.osd));
        meridian_loop::spawn(async move {
            match backlight.ask::<(f64,)>("StepBrightness", &(step,)).await {
                Ok((level,)) => {
                    if let Some(osd) = osd {
                        osd.show(
                            "display-brightness-symbolic",
                            Some((level, 1.0, Sets::Brightness)),
                        );
                    }
                }
                Err(error) => tracing::warn!("the brightness was not stepped: {error}"),
            }
        });
    }
}

pub(super) fn slider_tile(tiles: Tiles, levels: Vec<View<Message>>) -> View<Message> {
    if levels.is_empty() {
        return overlay![]
            .min_size(0.0, tiles.height)
            .radius_within(super::CARD_RADIUS, super::CARD_PADDING.left)
            .control(true)
            .into();
    }
    column(levels).spacing(tiles.spacing).into()
}

fn slider_button(name: &str, tooltip: String, pressed: Event) -> View<Message> {
    let size = if name == "go-next-symbolic" {
        SYMBOL
    } else {
        SLIDER_SYMBOL
    };
    overlay![symbol(name, size).align(Align::Center, Align::Center)]
        .min_size(SLIDER_ICON, SLIDER_ICON)
        .radius(meridian_toolkit::style::control_radius(SLIDER_ICON))
        .item_control(true)
        .tooltip(tooltip)
        .on_press(Message::Center(pressed))
        .align(Align::Start, Align::Center)
        .into()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{HeldSlider, KeyStep, SLID_KEPT, Slider};

    fn at(ms: u64) -> Instant {
        thread_local!(static START: Instant = Instant::now());
        START.with(|start| *start + Duration::from_millis(ms))
    }

    #[test]
    fn a_held_key_steps_on_from_what_it_set() {
        let mut last = KeyStep::default();
        assert!((last.stepped(at(10_000), 0.5, 0.05, 1.0) - 0.55).abs() < 1e-9);
        // The service has not caught up yet.
        assert!((last.stepped(at(10_100), 0.5, 0.05, 1.0) - 0.6).abs() < 1e-9);
        // Let go for long, it starts from what the service says.
        assert!((last.stepped(at(20_000), 0.3, 0.05, 1.0) - 0.35).abs() < 1e-9);
    }

    #[test]
    fn a_key_steps_on_from_a_level_set_elsewhere_meanwhile() {
        let mut last = KeyStep::default();
        assert!((last.stepped(at(10_000), 0.1, -0.05, 1.0) - 0.05).abs() < 1e-9);
        // Caught up with the key, then turned up with the slider, all
        // within the moment a held key would take.
        assert!((last.stepped(at(10_100), 0.8, -0.05, 1.0) - 0.75).abs() < 1e-9);
    }

    #[test]
    fn keys_go_no_louder_than_normal_unless_it_already_is() {
        let mut last = KeyStep::default();
        assert!((last.stepped(at(10_000), 0.98, 0.05, 1.0) - 1.0).abs() < 1e-9);
        let mut last = KeyStep::default();
        assert!((last.stepped(at(10_000), 1.2, 0.05, 1.0) - 1.2).abs() < 1e-9);
        assert!((last.stepped(at(30_000), 0.02, -0.05, 1.0)).abs() < 1e-9);
    }

    #[test]
    fn a_released_slider_keeps_its_value_until_settled() {
        let held = HeldSlider::new(Slider::Volume, 0.75, true, at(10_000));
        assert_eq!(held.shown(&Slider::Volume, at(20_000)), Some(0.75));
        assert_eq!(held.shown(&Slider::Brightness, at(10_000)), None);
        assert!(held.same_value(&Slider::Volume, 0.75));
        assert!(!held.same_value(&Slider::Volume, 0.80));
        assert!(!held.settled(at(20_000)));

        let released = HeldSlider::new(Slider::Volume, 0.75, false, at(10_000));
        assert!(!released.same_value(&Slider::Volume, 0.75));
        assert_eq!(released.shown(&Slider::Volume, at(10_100)), Some(0.75));
        assert!(!released.settled(at(10_100)));
        let after = at(10_000) + SLID_KEPT;
        assert_eq!(released.shown(&Slider::Volume, after), None);
        assert!(released.settled(after));
    }
}
