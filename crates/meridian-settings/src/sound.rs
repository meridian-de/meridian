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

use gio::prelude::*;
use meridian_i18n::{gettext, ngettext_f};
use meridian_themes::{Theme, folders, sound_themes};
use meridian_toolkit::{
    Align, Paint, Sender, Side, Sides, Steps, Timer, View, action_row, balance_slider, boxed_list,
    column, combo_row, dialog, empty, gio_icon, icon, label, overlay, popover_menu,
    preferences_group, preferences_page, row, slider,
    style::{DIM, DISABLED, Style},
    volume_slider,
};

use crate::{
    rows::{
        Choice, Pill, SUFFIX_SPACING, choices, follow, group, installed_settings, pill, scale,
        spin, switch, text_button, write,
    },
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
    Alert,
}

#[derive(Clone)]
pub enum Message {
    Proxy(gio::DBusProxy),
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
    AlertVolume(f64, bool),
    Preview,
}

struct Sound {
    sender: Sender<Shown>,
    proxy: Option<gio::DBusProxy>,
    owner: Option<String>,
    sound: Option<gio::Settings>,
    alerts: Option<gio::Settings>,
    bell: Option<gio::Settings>,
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
    let alerts = installed_settings(sender, "org.gnome.desktop.sound");
    let theme = alerts
        .as_ref()
        .map(|alerts| alerts.string("theme-name").to_string())
        .unwrap_or_default();
    let page = Sound {
        sender: sender.clone(),
        proxy: None,
        owner: None,
        sound: installed_settings(sender, "org.meridian.sound"),
        bell: installed_settings(sender, "org.gnome.desktop.wm.preferences"),
        themes: if alerts.is_some() {
            sound_themes(&folders("sounds"))
        } else {
            Vec::new()
        },
        alerts,
        theme,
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
            let Ok(proxy) = gio::DBusProxy::for_bus_future(
                gio::BusType::Session,
                gio::DBusProxyFlags::NONE,
                None,
                DAEMON,
                AUDIO_PATH,
                AUDIO,
            )
            .await
            else {
                return;
            };
            let told = sender.clone();
            proxy.connect_local("g-signal", false, move |values| {
                if values[2].get::<String>().as_deref() == Ok("Levels")
                    && let Ok(levels) = values[3].get::<glib::Variant>()
                    && let Some((output, input)) = levels.get::<(f64, f64)>()
                {
                    told.send(Shown::Sound(Message::Levels(output, input)));
                }
                None
            });
            let changed = sender.clone();
            follow(&proxy, move |_| changed.send(Shown::Refresh));
            sender.send(Shown::Sound(Message::Proxy(proxy)));
        });
    }

    fn call(&self, method: &'static str, parameters: glib::Variant) {
        let Some(proxy) = self.proxy.clone() else {
            return;
        };
        glib::spawn_future_local(async move {
            if let Err(error) = proxy
                .call_future(method, Some(&parameters), gio::DBusCallFlags::NONE, -1)
                .await
            {
                tracing::warn!("{method} failed: {error}");
            }
        });
    }

    fn cached<T: glib::variant::FromVariant>(&self, name: &str) -> Option<T> {
        self.proxy.as_ref()?.cached_property(name)?.get()
    }

    fn there(&self) -> bool {
        self.proxy
            .as_ref()
            .is_some_and(|proxy| proxy.name_owner().is_some())
    }

    fn slid(&self, slid: Slid, told: f64) -> f64 {
        match self.moved.get(&slid) {
            Some(&(value, at)) if at.elapsed() < HELD => value,
            _ => told,
        }
    }

    fn top(&self) -> f64 {
        if self
            .sound
            .as_ref()
            .is_some_and(|sound| sound.boolean("louder"))
        {
            LOUDER
        } else {
            1.0
        }
    }

    fn watch_levels(&mut self, watched: bool) {
        if watched {
            self.call("WatchLevels", ().to_variant());
        } else {
            self.call("UnwatchLevels", ().to_variant());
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

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn endpoint(&self, ui: &Ui, style: &Style, kind: &'static Kind) -> Option<View<Shown>> {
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
                style,
                gettext(kind.device),
                "",
                &labels,
                chosen.unwrap_or(labels.len()),
                ui.is_open(kind.list),
                Shown::Open(kind.list.to_owned()),
                move |at| {
                    Shown::Both(Rc::from([
                        Shown::Dismiss,
                        Shown::Sound(Message::Device(output, at)),
                    ]))
                },
                Shown::Dismiss,
            )
            .key(kind.list),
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
                    style,
                    gettext("Profile"),
                    "",
                    &labels,
                    chosen.unwrap_or(labels.len()),
                    ui.is_open(kind.profiles),
                    Shown::Open(kind.profiles.to_owned()),
                    move |at| {
                        Shown::Both(Rc::from([
                            Shown::Dismiss,
                            Shown::Sound(Message::Profile(output, at)),
                        ]))
                    },
                    Shown::Dismiss,
                )
                .key(kind.profiles),
            );
        }
        let top = if output { self.top() } else { 1.0 };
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
            style,
            volume as f32,
            top as f32,
            level as f32,
            self.held == Some(Slid::Volume(output)),
            move |value, held| {
                Shown::Sound(Message::Slide(Slid::Volume(output), f64::from(value), held))
            },
        )
        .least(VOLUME, 0.0);
        rows.push(
            action_row(
                style,
                gettext("Volume"),
                "",
                [],
                [row([
                    slider,
                    mute_button(
                        kind.mute_icon,
                        muted,
                        Shown::Sound(Message::Mute(output, !muted)),
                    ),
                ])
                .spacing(SUFFIX_SPACING)],
                None,
            )
            .key(kind.volume),
        );
        if output {
            rows.extend(self.balance_and_test(style));
            if let Some(sound) = &self.sound {
                rows.push(switch(
                    style,
                    sound,
                    "louder",
                    gettext("Louder Than 100%"),
                    gettext("The volume goes up to 150%, which can distort the sound"),
                ));
            }
        }
        Some(
            preferences_group(
                gettext(kind.title),
                "",
                None,
                [boxed_list(style, false, None, rows)],
            )
            .key(kind.title),
        )
    }

    fn balance_and_test(&self, style: &Style) -> Vec<View<Shown>> {
        let channels: Vec<String> = self.cached("Channels").unwrap_or_default();
        let sided = |sides: [&str; 3]| channels.iter().any(|channel| sides.contains(&&**channel));
        let mut rows = Vec::new();
        if sided(["FL", "SL", "RL"]) && sided(["FR", "SR", "RR"]) {
            let balance = self.slid(Slid::Balance, self.cached("Balance").unwrap_or(0.0));
            let side = |text: String| {
                label(text)
                    .font(meridian_toolkit::SMALL_FONT)
                    .opacity(DIM)
                    .align(Align::Center, Align::Center)
            };
            #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
            let share = f64::midpoint(balance, 1.0) as f32;
            rows.push(
                action_row(
                    style,
                    gettext("Balance"),
                    "",
                    [],
                    [row([
                        side(gettext("Left")),
                        balance_slider(
                            style,
                            share,
                            self.held == Some(Slid::Balance),
                            |share, held| {
                                Shown::Sound(Message::Slide(
                                    Slid::Balance,
                                    f64::from(share) * 2.0 - 1.0,
                                    held,
                                ))
                            },
                        )
                        .least(BALANCE, 0.0),
                        side(gettext("Right")),
                    ])
                    .spacing(6.0)],
                    None,
                )
                .key("balance"),
            );
        }
        if channels
            .iter()
            .any(|channel| SPEAKERS.iter().any(|(speaker, ..)| speaker == channel))
        {
            rows.push(
                action_row(
                    style,
                    gettext("Test Speakers"),
                    gettext("Hear each speaker say where it is"),
                    [],
                    [text_button(gettext("Test")).on_press(Shown::Sound(Message::Testing(true)))],
                    Some(Shown::Sound(Message::Testing(true))),
                )
                .key("test"),
            );
        }
        rows
    }

    fn apps_group(&self, style: &Style) -> Option<View<Shown>> {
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
                style,
                "",
                "",
                [action_row(
                    style,
                    gettext("Apps"),
                    subtitle,
                    [],
                    [icon("go-next-symbolic", 16.0)],
                    Some(Shown::Sound(Message::Apps(true))),
                )
                .key("apps")],
            )
            .key("apps"),
        )
    }

    fn vibration_group(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        let sound = self.sound.as_ref().filter(|_| ui.motor())?;
        let rows = [
            scale(
                ui,
                style,
                sound,
                "vibration-strength",
                gettext("Strength"),
                (0.2, 1.0),
            ),
            switch(
                style,
                sound,
                "vibrate-long-press",
                gettext("Long Press"),
                gettext("A tick as a held icon, tile or banner opens its menu"),
            ),
            switch(
                style,
                sound,
                "vibrate-edges",
                gettext("Gestures"),
                gettext("A tick as a swipe from an edge passes where it acts"),
            ),
            switch(
                style,
                sound,
                "vibrate-keys",
                gettext("Keyboard"),
                gettext("A short tick for every on-screen key"),
            ),
            switch(
                style,
                sound,
                "vibrate-controls",
                gettext("Switches and Sliders"),
                gettext("A tick as a switch or tile turns, and as a slider reaches its end"),
            ),
        ];
        Some(group(style, gettext("Vibration"), "", rows).key("vibration"))
    }

    fn alerts_group(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        let mut rows = Vec::new();
        let on = self
            .alerts
            .as_ref()
            .is_none_or(|alerts| alerts.boolean("event-sounds"));
        let dimmed = |row: View<Shown>| {
            if on {
                row
            } else {
                row.sensitive(false).opacity(DISABLED)
            }
        };
        if let Some(alerts) = &self.alerts {
            rows.push(switch(
                style,
                alerts,
                "event-sounds",
                gettext("Alert Sounds"),
                gettext("For events such as a screenshot taken or a notification"),
            ));
            let choices_of = self
                .themes
                .iter()
                .map(|Theme { id, name, .. }| Choice::new(id.as_str(), name.clone()))
                .collect();
            rows.push(dimmed(choices(
                ui,
                style,
                alerts,
                "theme-name",
                gettext("Sound Theme"),
                "",
                choices_of,
                None,
            )));
        }
        if let Some(sound) = &self.sound {
            #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
            let volume = sound.double("alert-volume") as f32;
            rows.push(dimmed(
                action_row(
                    style,
                    gettext("Alert Volume"),
                    "",
                    [],
                    [slider(
                        style,
                        volume,
                        self.held == Some(Slid::Alert),
                        |share, held| Shown::Sound(Message::AlertVolume(f64::from(share), held)),
                    )
                    .least(VOLUME, 0.0)],
                    None,
                )
                .key("alert-volume"),
            ));
        }
        if let Some(bell) = &self.bell {
            rows.push(switch(
                style,
                bell,
                "audible-bell",
                gettext("App Bells"),
                gettext("Heard when an app rings, a terminal for one"),
            ));
        }
        (!rows.is_empty()).then(|| {
            preferences_group(
                gettext("Alerts"),
                "",
                None,
                [boxed_list(style, false, None, rows)],
            )
            .key("alerts")
        })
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
        style: &Style,
        kind: &'static Kind,
        playing: &Playing,
        app_icon: &gio::Icon,
        devices: &[(String, String)],
    ) -> View<Shown> {
        let (id, name, _, _, volume, muted, target) = playing;
        let id = *id;
        let top = if kind.output { self.top() } else { 1.0 };
        let volume = self.slid(Slid::App(id), *volume);
        let menu_id = format!("app-target:{id}");
        let device = devices.iter().find(|(name, _)| name == target).map_or_else(
            || gettext("Default"),
            |(_, description)| description.clone(),
        );
        let mut chooser = overlay([row([
            label(device)
                .ellipsize()
                .align(Align::Start, Align::Center)
                .expand(true, false),
            icon("pan-down-symbolic", 16.0).align(Align::Center, Align::Center),
        ])
        .spacing(6.0)
        .margin(Sides {
            left: 10.0,
            right: 10.0,
            ..Sides::default()
        })])
        .least(APP_DEVICE, MUTE)
        .most_across(APP_DEVICE)
        .radius(8.0)
        .hovered_fill(Paint::Current(0.07))
        .pressed_fill(Paint::Current(0.16))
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
                .popover(Side::Bottom, popover_menu(style, items))
                .on_popover_dismissed(Shown::Dismiss);
        }
        #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
        let slider = volume_slider(
            style,
            volume as f32,
            top as f32,
            0.0,
            self.held == Some(Slid::App(id)),
            move |value, held| Shown::Sound(Message::Slide(Slid::App(id), f64::from(value), held)),
        )
        .least(APP_VOLUME, 0.0);
        action_row(
            style,
            name.clone(),
            "",
            [gio_icon(app_icon, 32.0)],
            [row([
                slider,
                mute_button(
                    kind.mute_icon,
                    *muted,
                    Shown::Sound(Message::AppMute(id, !muted)),
                ),
                chooser.key("device"),
            ])
            .spacing(SUFFIX_SPACING)],
            None,
        )
        .key(("app", id))
    }

    fn apps_dialog(&self, ui: &Ui, style: &Style) -> View<Shown> {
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
                .map(|(playing, icon)| self.app_row(ui, style, kind, playing, icon, &devices))
                .collect();
            groups.push(
                preferences_group(title, "", None, [boxed_list(style, false, None, rows)])
                    .key(kind.streams),
            );
        }
        let content = if groups.is_empty() {
            overlay([column([
                icon("audio-x-generic-symbolic", 128.0)
                    .opacity(0.5)
                    .align(Align::Center, Align::Center),
                label(gettext("No Apps Playing or Recording"))
                    .font(meridian_toolkit::TITLE_FONT)
                    .wrap()
                    .centred(),
            ])
            .spacing(24.0)
            .align(Align::Center, Align::Center)])
            .least(0.0, APPS_HEIGHT)
        } else {
            preferences_page(groups)
                .least(0.0, APPS_HEIGHT)
                .grows_to(APPS_HEIGHT)
        };
        dialog(
            style,
            gettext("Apps"),
            APPS_WIDTH,
            Shown::Sound(Message::Apps(false)),
            content,
        )
    }

    fn test_dialog(&self, style: &Style) -> View<Shown> {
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
                        pill(style, speaker_name(speaker), Pill::Plain)
                            .on_press(Shown::Sound(Message::TestChannel(speaker)))
                            .key(speaker)
                    })
            }))
            .homogeneous()
            .spacing(12.0)
            .key(at_row)
        });
        let content = column(lines).spacing(12.0).margin(Sides {
            top: 12.0,
            right: 24.0,
            bottom: 24.0,
            left: 24.0,
        });
        dialog(
            style,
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
                let owner = self
                    .proxy
                    .as_ref()
                    .and_then(gio::prelude::DBusProxyExt::name_owner)
                    .map(|owner| owner.to_string());
                // A daemon started again has forgotten who watched.
                if owner != self.owner {
                    self.owner = owner;
                    if self.owner.is_some() && self.shown {
                        self.watch_levels(true);
                    }
                }
                if let Some(alerts) = &self.alerts {
                    let theme = alerts.string("theme-name").to_string();
                    if theme != self.theme {
                        self.theme = theme;
                        self.preview();
                    }
                }
                return;
            }
            Shown::Escape if self.testing => &Message::Testing(false),
            Shown::Escape if self.apps => &Message::Apps(false),
            _ => return,
        };
        match message {
            Message::Proxy(proxy) => {
                self.owner = proxy.name_owner().map(|owner| owner.to_string());
                self.proxy = Some(proxy.clone());
                if self.shown {
                    self.watch_levels(true);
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
                    self.call(kind.set_default, (name.as_str(),).to_variant());
                }
            }
            &Message::Profile(output, at) => {
                let kind = if output { &OUTPUT } else { &INPUT };
                let profiles: Vec<(i32, String)> = self.cached(kind.profiles).unwrap_or_default();
                if let Some((index, _)) = profiles.get(at) {
                    self.call(kind.set_profile, (*index,).to_variant());
                }
            }
            &Message::Slide(slid, value, held) => {
                self.moved.insert(slid, (value, Instant::now()));
                self.held = held.then_some(slid);
                match slid {
                    Slid::Volume(output) => {
                        let kind = if output { &OUTPUT } else { &INPUT };
                        self.call(kind.set_volume, (value,).to_variant());
                    }
                    Slid::Balance => self.call("SetBalance", (value,).to_variant()),
                    Slid::App(id) => self.call("SetStreamVolume", (id, value).to_variant()),
                    Slid::Alert => {}
                }
            }
            &Message::Mute(output, muted) => {
                let kind = if output { &OUTPUT } else { &INPUT };
                self.call(kind.set_muted, (muted,).to_variant());
            }
            &Message::AppMute(id, muted) => self.call("SetStreamMuted", (id, muted).to_variant()),
            Message::AppTarget(id, name) => {
                self.call("SetStreamTarget", (*id, name.as_str()).to_variant());
            }
            &Message::Testing(testing) => self.testing = testing,
            Message::TestChannel(speaker) => self.call("TestChannel", (*speaker,).to_variant()),
            &Message::Apps(apps) => self.apps = apps,
            &Message::AlertVolume(volume, held) => {
                self.held = held.then_some(Slid::Alert);
                if let Some(sound) = &self.sound {
                    write(sound, "alert-volume", &volume.to_variant());
                }
                self.preview();
            }
            Message::Preview => {
                self.preview = None;
                self.call("Play", (PREVIEW_SOUND,).to_variant());
            }
        }
    }

    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let mut groups: Vec<View<Shown>> = [&OUTPUT, &INPUT]
            .into_iter()
            .filter_map(|kind| self.endpoint(ui, style, kind))
            .collect();
        groups.extend(self.apps_group(style));
        groups.extend(self.alerts_group(ui, style));
        groups.extend(self.vibration_group(ui, style));
        if let Some(sound) = &self.sound {
            let mut rows = vec![spin(
                ui,
                style,
                sound,
                "volume-step",
                gettext("Volume Step"),
                gettext("Percent for each press of a volume key"),
                Steps::new(1.0, 25.0, 1.0),
            )];
            // Only a phone shows the keys' slider at an edge.
            if ui.outputs().iter().any(|output| output.mobile) {
                rows.push(choices(
                    ui,
                    style,
                    sound,
                    "volume-slider-side",
                    gettext("Volume Slider"),
                    gettext("The edge of the screen the volume keys show it at"),
                    vec![
                        Choice::new("right", gettext("Right Edge")),
                        Choice::new("left", gettext("Left Edge")),
                    ],
                    None,
                ));
            }
            groups.push(group(style, gettext("Volume Keys"), "", rows).key("keys"));
        }
        preferences_page(groups)
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        if self.testing {
            return Some(self.test_dialog(style));
        }
        self.apps.then(|| self.apps_dialog(ui, style))
    }

    fn showing(&mut self, shown: bool) {
        if self.shown != shown {
            self.shown = shown;
            self.watch_levels(shown);
        }
    }
}

fn mute_button(name: &str, muted: bool, pressed: Shown) -> View<Shown> {
    overlay([icon(name, 16.0)
        .opacity(if muted { 1.0 } else { UNMUTED })
        .align(Align::Center, Align::Center)])
    .least(MUTE, MUTE)
    .radius(8.0)
    .hovered_fill(Paint::Current(0.07))
    .pressed_fill(Paint::Current(0.16))
    .tooltip(gettext("Mute"))
    .on_press(pressed)
    .key("mute")
}

fn find_app_icon(icon: &str, app_id: &str, name: &str) -> gio::Icon {
    let theme = gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup("org.gnome.desktop.interface", true))
        .map(|_| {
            gio::Settings::new("org.gnome.desktop.interface")
                .string("icon-theme")
                .to_string()
        })
        .unwrap_or_default();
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
