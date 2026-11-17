//! Sound: the outputs and inputs, the default ones' profiles, volumes and
//! levels, the output's balance and a test of its speakers; the apps
//! playing and recording, each at its own volume and sent where it is, all
//! from meridian-daemon; whether alerts and apps' bells are heard, the theme
//! alerts come from and how loud they are; and how far the volume keys turn
//! the volume.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use gio::prelude::*;
use meridian_config::groups;
use meridian_i18n::{gettext, ngettext_f};
use meridian_themes::{Theme, folders, sound_themes};
use meridian_toolkit::{
    Align, Insets, Paint, Sender, Side, Steps, Timer, View, Widget, WidgetAccess, WidgetInput,
    WidgetLayout, WidgetLook, balance_slider, column, combo_row, dialog, empty, gio_icon, icon,
    label, list_row, overlay, popover_menu, row, section, sections, slider,
    style::{DIM, DISABLED},
    volume_slider,
};

use crate::{
    bus::{Properties, get},
    config,
    rows::{Pill, SUFFIX_SPACING, group, pill},
    window::{Message as Shown, Page, Ui},
};

const DAEMON: &str = "org.meridian.Daemon";
const AUDIO_PATH: &str = "/org/meridian/Audio";
const AUDIO: &str = "org.meridian.Audio";
const LOUDER: f64 = 1.5;
/// A volume the user moved is not moved back by what the daemon said
/// before for this long.
const HELD: Duration = Duration::from_millis(500);
/// How long after the alert volume or the theme last changed an alert is
/// played to hear them by: once the change is stored, for the daemon to
/// play it as changed.
const PREVIEW_AFTER: Duration = Duration::from_millis(300);
const PREVIEW_SOUND: &str = "message-new-instant";
const ALERT_VOLUME: &str = "alert-volume";
/// How wide the sliders are at most: a device's, the balance's, an app's;
/// and the button an app's device is picked with. A narrow window narrows
/// a device's slider and the balance's down to the least.
const SLIDER_LEAST: f32 = 96.0;
const VOLUME: f32 = 280.0;
const BALANCE: f32 = 220.0;
const APP_VOLUME: f32 = 180.0;
const APP_DEVICE: f32 = 160.0;
const APPS_WIDTH: f32 = 640.0;
const APPS_HEIGHT: f32 = 473.0;
const TEST_WIDTH: f32 = 476.0;
const MUTE: f32 = 34.0;
const UNMUTED: f32 = 0.4;

type Playing = (u32, String, String, String, f64, bool, String);

struct Kind {
    output: bool,
    there: &'static str,
    list: &'static str,
    default: &'static str,
    volume: &'static str,
    muted: &'static str,
    profiles: &'static str,
    profile: &'static str,
    streams: &'static str,
    set_default: &'static str,
    set_volume: &'static str,
    set_muted: &'static str,
    set_profile: &'static str,
    title: &'static str,
    device: &'static str,
    mute_icon: &'static str,
}

const OUTPUT: Kind = Kind {
    output: true,
    there: "Available",
    list: "Outputs",
    default: "DefaultOutput",
    volume: "Volume",
    muted: "Muted",
    profiles: "OutputProfiles",
    profile: "OutputProfile",
    streams: "Streams",
    set_default: "SetDefaultOutput",
    set_volume: "SetVolume",
    set_muted: "SetMuted",
    set_profile: "SetOutputProfile",
    title: meridian_i18n::gettext_noop("Output"),
    device: meridian_i18n::gettext_noop("Output Device"),
    mute_icon: "audio-volume-muted-symbolic",
};

const INPUT: Kind = Kind {
    output: false,
    there: "HasInput",
    list: "Inputs",
    default: "DefaultInput",
    volume: "InputVolume",
    muted: "InputMuted",
    profiles: "InputProfiles",
    profile: "InputProfile",
    streams: "RecordingStreams",
    set_default: "SetDefaultInput",
    set_volume: "SetInputVolume",
    set_muted: "SetInputMuted",
    set_profile: "SetInputProfile",
    title: meridian_i18n::gettext_noop("Input"),
    device: meridian_i18n::gettext_noop("Input Device"),
    mute_icon: "microphone-disabled-symbolic",
};

const SPEAKERS: [(&str, usize, usize); 9] = [
    ("FL", 0, 0),
    ("FC", 1, 0),
    ("FR", 2, 0),
    ("SL", 0, 1),
    ("LFE", 1, 1),
    ("SR", 2, 1),
    ("RL", 0, 2),
    ("RC", 1, 2),
    ("RR", 2, 2),
];

fn speaker_name(speaker: &str) -> String {
    match speaker {
        "FL" => gettext("Front Left"),
        "FC" => gettext("Front Centre"),
        "FR" => gettext("Front Right"),
        "SL" => gettext("Side Left"),
        "LFE" => gettext("Subwoofer"),
        "SR" => gettext("Side Right"),
        "RL" => gettext("Rear Left"),
        "RC" => gettext("Rear Centre"),
        _ => gettext("Rear Right"),
    }
}

/// What a slider the user moves stands for, to keep showing where they
/// moved it until the daemon catches up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slid {
    Volume(bool),
    Balance,
    App(u32),
}

#[derive(Clone)]
pub enum Message {
    /// What the daemon tells of the sound, none while it is not running.
    Audio(Properties),
    /// The daemon's unique name, while it runs.
    Owner(Option<String>),
    Levels(f64, f64),
    Device(bool, usize),
    Profile(bool, usize),
    Slide(Slid, f64, bool),
    Mute(bool, bool),
    AppMute(u32, bool),
    AppTarget(u32, String),
    Testing(bool),
    TestChannel(&'static str),
    Apps(bool),
    /// The alert volume let go at.
    AlertVolume(f64),
    Preview,
}

struct Sound {
    sender: Sender<Shown>,
    audio: Properties,
    owner: Option<String>,
    themes: Vec<Theme>,
    theme: String,
    shown: bool,
    levels: (f64, f64),
    moved: HashMap<Slid, (f64, Instant)>,
    held: Option<Slid>,
    testing: bool,
    apps: bool,
    preview: Option<Timer>,
    icons: RefCell<HashMap<(String, String, String), gio::Icon>>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let page = Sound {
        sender: sender.clone(),
        audio: Properties::new(),
        owner: None,
        themes: sound_themes(&folders("sounds")),
        theme: config::get::<groups::Sound>().theme,
        shown: false,
        levels: (0.0, 0.0),
        moved: HashMap::new(),
        held: None,
        testing: false,
        apps: false,
        preview: None,
        icons: RefCell::default(),
    };
    page.connect();
    Box::new(page)
}

impl Sound {
    fn connect(&self) {
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            if let Err(error) = follow(&sender).await {
                tracing::warn!("the sound is not followed: {error}");
            }
        });
    }

    fn cached<T: TryFrom<zbus::zvariant::OwnedValue>>(&self, name: &str) -> Option<T> {
        get(&self.audio, name)
    }

    fn there(&self) -> bool {
        self.owner.is_some()
    }

    fn slid(&self, slid: Slid, told: f64) -> f64 {
        match self.moved.get(&slid) {
            Some(&(value, at)) if at.elapsed() < HELD => value,
            _ => told,
        }
    }

    fn top() -> f64 {
        if config::get::<groups::Sound>().louder {
            LOUDER
        } else {
            1.0
        }
    }

    fn watch_levels(&mut self, watched: bool) {
        if watched {
            call("WatchLevels", ());
        } else {
            call("UnwatchLevels", ());
            self.levels = (0.0, 0.0);
        }
    }

    fn preview(&mut self) {
        self.preview = Some(
            self.sender
                .after(PREVIEW_AFTER, Shown::Sound(Message::Preview)),
        );
    }

    fn devices(&self, kind: &Kind) -> Vec<(String, String)> {
        self.cached(kind.list).unwrap_or_default()
    }

    fn endpoint(&self, kind: &'static Kind) -> Option<View<Shown>> {
        if !self.there() || !self.cached::<bool>(kind.there).unwrap_or(false) {
            return None;
        }
        let output = kind.output;
        let devices = self.devices(kind);
        let default: String = self.cached(kind.default).unwrap_or_default();
        let chosen = devices.iter().position(|(name, _)| *name == default);
        let labels: Vec<String> = devices
            .iter()
            .map(|(_, description)| description.clone())
            .collect();
        let mut rows = vec![
            combo_row(
                gettext(kind.device),
                &labels,
                chosen.unwrap_or(labels.len()),
                move |at| Shown::Sound(Message::Device(output, at)),
            )
            .key(kind.list)
            .into(),
        ];
        let profiles: Vec<(i32, String)> = self.cached(kind.profiles).unwrap_or_default();
        if profiles.len() > 1 {
            let current: i32 = self.cached(kind.profile).unwrap_or(-1);
            let chosen = profiles.iter().position(|(index, _)| *index == current);
            let labels: Vec<String> = profiles
                .iter()
                .map(|(_, description)| description.clone())
                .collect();
            rows.push(
                combo_row(
                    gettext("Profile"),
                    &labels,
                    chosen.unwrap_or(labels.len()),
                    move |at| Shown::Sound(Message::Profile(output, at)),
                )
                .key(kind.profiles)
                .into(),
            );
        }
        let top = if output { Self::top() } else { 1.0 };
        let volume = self.slid(
            Slid::Volume(output),
            self.cached(kind.volume).unwrap_or(0.0),
        );
        let muted = self.cached::<bool>(kind.muted).unwrap_or(false);
        let heard = if output { self.levels.0 } else { self.levels.1 };
        // A sink's monitor carries what it plays before its volume, a
        // source what it hears after.
        let level = if muted {
            0.0
        } else if output {
            heard * volume
        } else {
            heard.min(volume)
        };
        #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
        let slider = volume_slider(
            volume as f32,
            top as f32,
            level as f32,
            move |value, held| {
                Shown::Sound(Message::Slide(Slid::Volume(output), f64::from(value), held))
            },
        )
        .min_size(SLIDER_LEAST, 0.0)
        .max_width(VOLUME)
        .expand_width();
        rows.push(
            list_row(gettext("Volume"))
                .suffix(
                    row![
                        slider,
                        mute_button(
                            kind.mute_icon,
                            muted,
                            Shown::Sound(Message::Mute(output, !muted)),
                        ),
                    ]
                    .spacing(SUFFIX_SPACING),
                )
                .key(kind.volume)
                .into(),
        );
        if output {
            rows.extend(self.balance_and_test());
            rows.push(config::switch::<groups::Sound>(
                |sound| &mut sound.louder,
                "louder",
                gettext("Louder Than 100%"),
                gettext("The volume goes up to 150%, which can distort the sound"),
            ));
        }
        Some(
            section(gettext(kind.title))
                .rows(rows)
                .key(kind.title)
                .into(),
        )
    }

    fn balance_and_test(&self) -> Vec<View<Shown>> {
        let channels: Vec<String> = self.cached("Channels").unwrap_or_default();
        let sided = |sides: [&str; 3]| channels.iter().any(|channel| sides.contains(&&**channel));
        let mut rows: Vec<View<Shown>> = Vec::new();
        if sided(["FL", "SL", "RL"]) && sided(["FR", "SR", "RR"]) {
            let balance = self.slid(Slid::Balance, self.cached("Balance").unwrap_or(0.0));
            let side = |text: String| {
                label(text)
                    .font(meridian_toolkit::Font::SMALL)
                    .opacity(DIM)
                    .align(Align::Center, Align::Center)
            };
            #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
            let share = f64::midpoint(balance, 1.0) as f32;
            rows.push(
                list_row(gettext("Balance"))
                    .suffix(
                        row![
                            side(gettext("Left")),
                            balance_slider(share, |share, held| {
                                Shown::Sound(Message::Slide(
                                    Slid::Balance,
                                    f64::from(share) * 2.0 - 1.0,
                                    held,
                                ))
                            })
                            .min_size(SLIDER_LEAST, 0.0)
                            .max_width(BALANCE)
                            .expand_width(),
                            side(gettext("Right")),
                        ]
                        .spacing(6.0),
                    )
                    .key("balance")
                    .into(),
            );
        }
        if channels
            .iter()
            .any(|channel| SPEAKERS.iter().any(|(speaker, ..)| speaker == channel))
        {
            rows.push(
                list_row(gettext("Test Speakers"))
                    .subtitle(gettext("Hear each speaker say where it is"))
                    .suffix(
                        meridian_toolkit::button(gettext("Test"))
                            .on_press(Shown::Sound(Message::Testing(true))),
                    )
                    .on_press(Shown::Sound(Message::Testing(true)))
                    .key("test")
                    .into(),
            );
        }
        rows
    }

    fn apps_group(&self) -> Option<View<Shown>> {
        if !self.there() {
            return None;
        }
        let count = |kind: &Kind| {
            self.cached::<Vec<Playing>>(kind.streams)
                .map_or(0, |playing| playing.len())
        };
        let (playing, recording) = (count(&OUTPUT), count(&INPUT));
        let counted = |n: usize, one: &str, many: &str| {
            (n > 0).then(|| {
                ngettext_f(
                    one,
                    many,
                    u32::try_from(n).unwrap_or(u32::MAX),
                    &[("count", &n.to_string())],
                )
            })
        };
        let parts: Vec<String> = [
            counted(playing, "{count} playing", "{count} playing"),
            counted(recording, "{count} recording", "{count} recording"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let subtitle = if parts.is_empty() {
            gettext("Nothing playing or recording")
        } else {
            parts.join(", ")
        };
        Some(
            group(
                "",
                "",
                [list_row(gettext("Apps"))
                    .subtitle(subtitle)
                    .suffix(icon("go-next-symbolic", 16.0))
                    .on_press(Shown::Sound(Message::Apps(true)))
                    .key("apps")],
            )
            .key("apps"),
        )
    }

    fn vibration_group(ui: &Ui) -> Option<View<Shown>> {
        if !ui.motor() {
            return None;
        }
        let rows = [
            config::scale::<groups::Sound, _>(
                ui,
                |sound| &mut sound.vibration_strength,
                "vibration-strength",
                gettext("Strength"),
                "",
                (groups::Sound::LEAST_VIBRATION, 1.0),
            ),
            config::switch::<groups::Sound>(
                |sound| &mut sound.vibrate_long_press,
                "vibrate-long-press",
                gettext("Long Press"),
                gettext("A tick as a held icon, tile or banner opens its menu"),
            ),
            config::switch::<groups::Sound>(
                |sound| &mut sound.vibrate_edges,
                "vibrate-edges",
                gettext("Gestures"),
                gettext("A tick as a swipe from an edge passes where it acts"),
            ),
            config::switch::<groups::Sound>(
                |sound| &mut sound.vibrate_keys,
                "vibrate-keys",
                gettext("Keyboard"),
                gettext("A short tick for every on-screen key"),
            ),
            config::switch::<groups::Sound>(
                |sound| &mut sound.vibrate_controls,
                "vibrate-controls",
                gettext("Switches and Sliders"),
                gettext("A tick as a switch or tile turns, and as a slider reaches its end"),
            ),
        ];
        Some(group(gettext("Vibration"), "", rows).key("vibration"))
    }

    fn alerts_group(&self, ui: &Ui) -> View<Shown> {
        let mut rows = Vec::new();
        let sound = config::get::<groups::Sound>();
        let on = sound.event_sounds;
        let dimmed = |row: View<Shown>| {
            if on {
                row
            } else {
                row.enabled(false).opacity(DISABLED)
            }
        };
        rows.push(config::switch::<groups::Sound>(
            |sound| &mut sound.event_sounds,
            "event-sounds",
            gettext("Alert Sounds"),
            gettext("For events such as a screenshot taken or a notification"),
        ));
        let mut themes: Vec<(String, String)> = (self.themes.iter())
            .map(|Theme { id, name, .. }| (id.clone(), name.clone()))
            .collect();
        // A theme set elsewhere and not found shows as it is named.
        if !themes.iter().any(|(id, _)| *id == sound.theme) {
            themes.push((sound.theme.clone(), sound.theme.clone()));
        }
        rows.push(dimmed(config::choices::<groups::Sound, _>(
            |sound| &mut sound.theme,
            "theme-name",
            gettext("Sound Theme"),
            "",
            themes,
        )));
        let volume = (ui.sliding(ALERT_VOLUME))
            .unwrap_or_else(|| config::get::<groups::Sound>().alert_volume);
        #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
        rows.push(dimmed(
            list_row(gettext("Alert Volume"))
                .suffix(
                    slider(volume as f32, |share, held| {
                        let volume = f64::from(share);
                        if held {
                            Shown::Sliding(ALERT_VOLUME, Some(volume))
                        } else {
                            Shown::Both(Rc::from([
                                Shown::Sliding(ALERT_VOLUME, None),
                                Shown::Sound(Message::AlertVolume(volume)),
                            ]))
                        }
                    })
                    .min_size(VOLUME, 0.0),
                )
                .key(ALERT_VOLUME)
                .into(),
        ));
        rows.push(config::switch::<groups::Sound>(
            |sound| &mut sound.audible_bell,
            "audible-bell",
            gettext("App Bells"),
            gettext("Heard when an app rings, a terminal for one"),
        ));
        section(gettext("Alerts")).rows(rows).key("alerts").into()
    }

    fn app_icon(&self, icon: &str, app_id: &str, name: &str) -> gio::Icon {
        self.icons
            .borrow_mut()
            .entry((icon.to_owned(), app_id.to_owned(), name.to_owned()))
            .or_insert_with(|| find_app_icon(icon, app_id, name))
            .clone()
    }

    fn app_row(
        &self,
        ui: &Ui,
        kind: &'static Kind,
        playing: &Playing,
        app_icon: &gio::Icon,
        devices: &[(String, String)],
    ) -> View<Shown> {
        let (id, name, _, _, volume, muted, target) = playing;
        let id = *id;
        let top = if kind.output { Self::top() } else { 1.0 };
        let volume = self.slid(Slid::App(id), *volume);
        let menu_id = format!("app-target:{id}");
        let device = devices.iter().find(|(name, _)| name == target).map_or_else(
            || gettext("Default"),
            |(_, description)| description.clone(),
        );
        let mut chooser = overlay![
            row![
                label(device)
                    .ellipsize()
                    .align(Align::Start, Align::Center)
                    .expand_width(),
                icon("pan-down-symbolic", 16.0).align(Align::Center, Align::Center),
            ]
            .spacing(6.0)
            .margin(Insets {
                left: 10.0,
                right: 10.0,
                ..Insets::default()
            })
        ]
        .min_size(APP_DEVICE, MUTE)
        .max_width(APP_DEVICE)
        .radius(8.0)
        .hover_background(Paint::Foreground(0.07))
        .pressed_background(Paint::Foreground(0.16))
        .tooltip(if kind.output {
            gettext("Output")
        } else {
            gettext("Input")
        })
        .on_press(Shown::Open(menu_id.clone()));
        if ui.is_open(&menu_id) {
            let items = std::iter::once((gettext("Default"), String::new()))
                .chain(
                    devices
                        .iter()
                        .map(|(name, description)| (description.clone(), name.clone())),
                )
                .map(|(text, name)| {
                    (
                        text,
                        Shown::Both(Rc::from([
                            Shown::Dismiss,
                            Shown::Sound(Message::AppTarget(id, name)),
                        ])),
                    )
                });
            chooser = chooser
                .popover(Side::Bottom, popover_menu(items))
                .on_popover_dismissed(Shown::Dismiss);
        }
        #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
        let slider = volume_slider(volume as f32, top as f32, 0.0, move |value, held| {
            Shown::Sound(Message::Slide(Slid::App(id), f64::from(value), held))
        })
        .min_size(APP_VOLUME, 0.0);
        list_row(name.clone())
            .prefix(gio_icon(app_icon, 32.0))
            .suffix(
                row![
                    slider,
                    mute_button(
                        kind.mute_icon,
                        *muted,
                        Shown::Sound(Message::AppMute(id, !muted)),
                    ),
                    chooser.key("device"),
                ]
                .spacing(SUFFIX_SPACING),
            )
            .key(("app", id))
            .into()
    }

    fn apps_dialog(&self, ui: &Ui) -> View<Shown> {
        let mut groups = Vec::new();
        for (kind, title) in [
            (&OUTPUT, gettext("Playing")),
            (&INPUT, gettext("Recording")),
        ] {
            let playing: Vec<Playing> = self.cached(kind.streams).unwrap_or_default();
            if playing.is_empty() {
                continue;
            }
            let devices = self.devices(kind);
            let icons: Vec<gio::Icon> = playing
                .iter()
                .map(|(_, name, icon, app_id, ..)| self.app_icon(icon, app_id, name))
                .collect();
            let rows: Vec<View<Shown>> = playing
                .iter()
                .zip(&icons)
                .map(|(playing, icon)| self.app_row(ui, kind, playing, icon, &devices))
                .collect();
            groups.push(section(title).rows(rows).key(kind.streams));
        }
        let content = if groups.is_empty() {
            overlay![
                column![
                    icon("audio-x-generic-symbolic", 128.0)
                        .opacity(0.5)
                        .align(Align::Center, Align::Center),
                    label(gettext("No Apps Playing or Recording"))
                        .font(meridian_toolkit::Font::TITLE)
                        .wrap()
                        .centered(),
                ]
                .spacing(24.0)
                .align(Align::Center, Align::Center)
            ]
            .min_size(0.0, APPS_HEIGHT)
        } else {
            sections(groups)
                .scrolled()
                .min_size(0.0, APPS_HEIGHT)
                .max_content_size(APPS_HEIGHT)
                .into()
        };
        dialog(
            gettext("Apps"),
            APPS_WIDTH,
            Shown::Sound(Message::Apps(false)),
            content,
        )
    }

    fn test_dialog(&self) -> View<Shown> {
        let channels: Vec<String> = self.cached("Channels").unwrap_or_default();
        let present: Vec<(&'static str, usize, usize)> = SPEAKERS
            .iter()
            .copied()
            .filter(|(speaker, ..)| channels.iter().any(|channel| channel == speaker))
            .collect();
        let used = |along: fn(&(&'static str, usize, usize)) -> usize| {
            let mut used: Vec<usize> = present.iter().map(along).collect();
            used.sort_unstable();
            used.dedup();
            used
        };
        let (columns, rows) = (used(|speaker| speaker.1), used(|speaker| speaker.2));
        let lines = rows.iter().map(|&at_row| {
            row(columns.iter().map(|&at_column| {
                present
                    .iter()
                    .find(|(_, column, row)| (*column, *row) == (at_column, at_row))
                    .map_or_else(empty, |&(speaker, ..)| {
                        pill(speaker_name(speaker), Pill::Plain)
                            .on_press(Shown::Sound(Message::TestChannel(speaker)))
                            .key(speaker)
                    })
            }))
            .homogeneous()
            .spacing(12.0)
            .key(at_row)
        });
        let content = column(lines).spacing(12.0).margin(Insets {
            top: 12.0,
            right: 24.0,
            bottom: 24.0,
            left: 24.0,
        });
        dialog(
            gettext("Test Speakers"),
            TEST_WIDTH,
            Shown::Sound(Message::Testing(false)),
            content,
        )
    }
}

impl Page for Sound {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Sound(message) => message,
            Shown::Refresh => {
                let theme = config::get::<groups::Sound>().theme;
                if theme != self.theme {
                    self.theme = theme;
                    self.preview();
                }
                return;
            }
            Shown::Escape if self.testing => &Message::Testing(false),
            Shown::Escape if self.apps => &Message::Apps(false),
            _ => return,
        };
        match message {
            Message::Audio(audio) => self.audio.clone_from(audio),
            Message::Owner(owner) => {
                // A daemon started again has forgotten who watched.
                if *owner != self.owner {
                    self.owner.clone_from(owner);
                    if self.owner.is_some() && self.shown {
                        self.watch_levels(true);
                    }
                }
            }
            &Message::Levels(output, input) => {
                if self.shown {
                    self.levels = (output.clamp(0.0, 1.0), input.clamp(0.0, 1.0));
                }
            }
            &Message::Device(output, at) => {
                let kind = if output { &OUTPUT } else { &INPUT };
                if let Some((name, _)) = self.devices(kind).get(at) {
                    call(kind.set_default, (name.clone(),));
                }
            }
            &Message::Profile(output, at) => {
                let kind = if output { &OUTPUT } else { &INPUT };
                let profiles: Vec<(i32, String)> = self.cached(kind.profiles).unwrap_or_default();
                if let Some((index, _)) = profiles.get(at) {
                    call(kind.set_profile, (*index,));
                }
            }
            &Message::Slide(slid, value, held) => {
                self.moved.insert(slid, (value, Instant::now()));
                self.held = held.then_some(slid);
                match slid {
                    Slid::Volume(output) => {
                        let kind = if output { &OUTPUT } else { &INPUT };
                        call(kind.set_volume, (value,));
                    }
                    Slid::Balance => call("SetBalance", (value,)),
                    Slid::App(id) => call("SetStreamVolume", (id, value)),
                }
            }
            &Message::Mute(output, muted) => {
                let kind = if output { &OUTPUT } else { &INPUT };
                call(kind.set_muted, (muted,));
            }
            &Message::AppMute(id, muted) => call("SetStreamMuted", (id, muted)),
            Message::AppTarget(id, name) => {
                call("SetStreamTarget", (*id, name.clone()));
            }
            &Message::Testing(testing) => self.testing = testing,
            Message::TestChannel(speaker) => call("TestChannel", (*speaker,)),
            &Message::Apps(apps) => self.apps = apps,
            &Message::AlertVolume(volume) => {
                config::change::<groups::Sound>(|sound| sound.alert_volume = volume);
                self.preview();
            }
            Message::Preview => {
                self.preview = None;
                call("Play", (PREVIEW_SOUND,));
            }
        }
    }

    fn view(&self, ui: &Ui) -> View<Shown> {
        let mut groups: Vec<View<Shown>> = [&OUTPUT, &INPUT]
            .into_iter()
            .filter_map(|kind| self.endpoint(kind))
            .collect();
        groups.extend(self.apps_group());
        groups.push(self.alerts_group(ui));
        groups.extend(Self::vibration_group(ui));
        let steps = groups::Sound::VOLUME_STEPS;
        let mut rows = vec![config::spin::<groups::Sound>(
            |sound| &mut sound.volume_step,
            "volume-step",
            gettext("Volume Step"),
            gettext("Percent for each press of a volume key"),
            Steps::new(f64::from(*steps.start()), f64::from(*steps.end()), 1.0),
        )];
        // Only a phone shows the keys' slider at an edge.
        if ui.outputs().iter().any(|output| output.mobile) {
            rows.push(config::choices::<groups::Sound, _>(
                |sound| &mut sound.volume_slider_side,
                "volume-slider-side",
                gettext("Volume Slider"),
                gettext("The edge of the screen the volume keys show it at"),
                vec![
                    (groups::Side::Right, gettext("Right Edge")),
                    (groups::Side::Left, gettext("Left Edge")),
                ],
            ));
        }
        groups.push(group(gettext("Volume Keys"), "", rows).key("keys"));
        sections(groups).into()
    }

    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        if self.testing {
            return Some(self.test_dialog());
        }
        self.apps.then(|| self.apps_dialog(ui))
    }

    fn showing(&mut self, shown: bool) {
        if self.shown != shown {
            self.shown = shown;
            self.watch_levels(shown);
        }
    }
}

fn mute_button(name: &str, muted: bool, pressed: Shown) -> View<Shown> {
    overlay![
        icon(name, 16.0)
            .opacity(if muted { 1.0 } else { UNMUTED })
            .align(Align::Center, Align::Center)
    ]
    .min_size(MUTE, MUTE)
    .radius(8.0)
    .hover_background(Paint::Foreground(0.07))
    .pressed_background(Paint::Foreground(0.16))
    .tooltip(gettext("Mute"))
    .on_press(pressed)
    .key("mute")
}

fn find_app_icon(icon: &str, app_id: &str, name: &str) -> gio::Icon {
    let theme = config::get::<groups::Themes>().icons;
    if !icon.is_empty()
        && meridian_icons::IconTheme::load(&theme)
            .find(icon, 32, 1)
            .is_some()
    {
        return gio::ThemedIcon::new(icon).upcast();
    }
    let app_id = app_id.to_lowercase();
    let entries = gio::AppInfo::all();
    let named = |matches: &dyn Fn(&gio::AppInfo) -> bool| {
        entries
            .iter()
            .filter(|entry| matches(entry))
            .find_map(gio::prelude::AppInfoExt::icon)
    };
    let id_of = |entry: &gio::AppInfo| {
        entry
            .id()
            .map(|id| id.trim_end_matches(".desktop").to_lowercase())
            .unwrap_or_default()
    };
    let by_app_id = (!app_id.is_empty())
        .then(|| {
            named(&|entry| {
                let id = id_of(entry);
                id == app_id || id.ends_with(&format!(".{app_id}"))
            })
            .or_else(|| {
                named(&|entry| {
                    let command = entry.commandline().unwrap_or_default();
                    let program = command.to_string_lossy();
                    program
                        .split_whitespace()
                        .next()
                        .and_then(|program| program.rsplit('/').next())
                        .is_some_and(|program| program.eq_ignore_ascii_case(&app_id))
                })
            })
        })
        .flatten();
    by_app_id
        .or_else(|| named(&|entry| entry.name().eq_ignore_ascii_case(name)))
        .unwrap_or_else(|| gio::ThemedIcon::new("audio-x-generic-symbolic").upcast())
}

async fn follow(sender: &Sender<Shown>) -> zbus::Result<()> {
    enum Told {
        Audio(Properties),
        Owner(Option<String>),
        Said(zbus::Message),
    }
    let bus = meridian_loop::bus::session().await?;
    let audio = meridian_loop::bus::watch_properties(&bus, (DAEMON, AUDIO_PATH, AUDIO), true)
        .await?
        .map(Told::Audio);
    let owners = meridian_loop::bus::owners(&bus, DAEMON)
        .await?
        .map(Told::Owner);
    let said = meridian_loop::bus::signals_of(&bus, DAEMON)
        .await?
        .map(Told::Said);
    let told = futures_util::stream::select(futures_util::stream::select(audio, owners), said);
    let mut told = std::pin::pin!(told);
    while let Some(told) = told.next().await {
        let message = match told {
            Told::Audio(audio) => Message::Audio(audio),
            Told::Owner(owner) => Message::Owner(owner),
            Told::Said(signal) => {
                let header = signal.header();
                let levels = header
                    .path()
                    .is_some_and(|path| path.as_str() == AUDIO_PATH)
                    && header
                        .member()
                        .is_some_and(|member| member.as_str() == "Levels");
                match levels
                    .then(|| meridian_loop::bus::body::<(f64, f64)>(&signal))
                    .flatten()
                {
                    Some((output, input)) => Message::Levels(output, input),
                    None => continue,
                }
            }
        };
        sender.send(Shown::Sound(message));
    }
    Ok(())
}

fn call(method: &'static str, body: impl serde::Serialize + zbus::zvariant::DynamicType + 'static) {
    glib::spawn_future_local(async move {
        let called = async {
            meridian_loop::bus::session()
                .await?
                .call_method(Some(DAEMON), AUDIO_PATH, Some(AUDIO), method, &body)
                .await
        };
        if let Err(error) = called.await {
            tracing::warn!("{method} failed: {error}");
        }
    });
}
