//! The applets of a bar, each a button in its lane as the layout places
//! it: Search, the workspaces, the focused window and its app's menu, the
//! clock, what apps listen to or watch, the keyboard layout, the on-screen
//! keyboard, recording, the clipboard, keeping the screen on, Do Not
//! Disturb, the System Monitor, Now Playing and the programs.

use meridian_applets::{Lane, Placement};
use meridian_config::groups;
use meridian_i18n::tr;
use meridian_toolkit::{
    Align, Anchor, Font, Insets, KeyboardInteractivity, Layer, LayerOptions, MENU_PADDING,
    MenuItem, Output, Side, Spring, Surface, View, Widget, WidgetAccess, WidgetInput, WidgetLayout,
    WidgetLook, WidgetMaterial, WidgetMotion, empty, icon, label, layer, menu, menu_card, overlay,
    paint, row, style::Style,
};

use super::{Bars, Message, Spot, dots, privacy::is_streamed};
use crate::{apps, edge::Look, now_playing, program, search_card, session, system_monitor};

pub(super) const FONT: Font = Font::HEADING.tabular();
/// The room around a button of the bar, which is as tall as the rest.
pub(super) const BUTTON_MARGIN: Insets = Insets {
    top: 4.0,
    right: 1.0,
    bottom: 4.0,
    left: 1.0,
};
const SIDES: f32 = 12.0;
const ICON_SIDES: f32 = 6.0;
const PROGRAM_SIDES: f32 = 10.0;
const LAYOUT_SIDES: f32 = 8.0;
const NOW_PLAYING_SIDES: f32 = 2.0;
pub(super) const ICON: f32 = 16.0;
/// Between the focused window's icon and its name, and how wide the name
/// gets before it is cut short.
const WINDOW_SPACING: f32 = 6.0;
const WINDOW_NAME_WIDEST: f32 = 400.0;
/// A keyboard layout's short name, two letters wide whatever the
/// language, so that switching moves nothing beside it.
const LAYOUT_WIDTH: f32 = 20.0;
pub(super) const MENU_GAP: f32 = 12.0;
const PRIVACY_ICON: f32 = 14.0;
const PRIVACY_SPACING: f32 = 6.0;
const PRIVACY_MARGIN: Insets = Insets {
    top: 5.0,
    right: 4.0,
    bottom: 5.0,
    left: 4.0,
};
const PRIVACY_PADDING: Insets = Insets {
    top: 2.0,
    right: 8.0,
    bottom: 2.0,
    left: 8.0,
};
const PILL_HEIGHT: f32 = 24.0;
/// How far the chip over a fullscreen window is from the display's top
/// right corner.
const CHIP_MARGIN: i32 = 8;
const KEPT: &[&str] = &[
    "search",
    "control-center",
    "privacy",
    "workspaces",
    "workspace-dots",
];
const LEFT_OUT_SPACING: f32 = 2.0;
const URGENT_DOT: f32 = 4.0;
const URGENT_DOT_GAP: f32 = 2.0;
const GAUGE: f32 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    NewWindow,
    Quit,
    Layout(u32),
    StopSharing,
    StopStreaming,
    StopRecording,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Layouts {
    names: Vec<String>,
    short: Vec<String>,
    active: usize,
}

impl From<&serde_json::Value> for Layouts {
    fn from(told: &serde_json::Value) -> Self {
        let strings = |list: &serde_json::Value| -> Vec<String> {
            list.as_array()
                .map(|list| {
                    list.iter()
                        .map(|name| name.as_str().unwrap_or_default().to_owned())
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            names: strings(&told["layouts"]),
            short: strings(&told["short"]),
            active: told["active"]
                .as_u64()
                .and_then(|active| usize::try_from(active).ok())
                .unwrap_or(1),
        }
    }
}

enum Piece {
    Applet(Box<View<Message>>, Option<String>),
    Space(f32),
}

impl Bars {
    pub(super) fn lane(
        &self,
        style: &Style,
        look: Look,
        output: &Output,
        lane: Lane,
        placed: &[Placement],
    ) -> Option<View<Message>> {
        let on_glass = style.glass && look.glass();
        let mobile = self.mobile_bar(&output.name);
        let in_lane: Vec<&Placement> = placed
            .iter()
            .filter(|placement| placement.lane == lane)
            .collect();
        let mut pieces: Vec<Piece> = Vec::new();
        if lane == Lane::Center {
            for placement in &in_lane {
                if let Some(privacy) = (placement.kind() == "privacy")
                    .then(|| {
                        let recording = self.stop_recording(placed);
                        self.privacy_pill(is_streamed(&output.name), recording)
                    })
                    .flatten()
                {
                    let balance = privacy
                        .margin(PRIVACY_MARGIN)
                        .align(Align::Start, Align::Center)
                        .opacity(0.0)
                        .enabled(false)
                        .key(format!("balance:{}", placement.instance))
                        .input_region();
                    pieces.push(Piece::Applet(Box::new(balance), None));
                }
            }
        }
        let mut gives_way = false;
        for (at, placement) in in_lane.iter().enumerate() {
            if placement.kind() == "space" {
                pieces.push(Piece::Space(Self::space_width(output, &placement.instance)));
                continue;
            }
            let spot = Spot {
                output: output.name.clone(),
                instance: placement.instance.clone(),
            };
            let Some(applet) = self.applet(style, on_glass, &spot, placement, placed) else {
                continue;
            };
            // Each glides to where it goes as one beside it grows or
            // shrinks, the workspaces as they change.
            let mut applet: View<Message> = overlay![applet]
                .animate(Spring::SWIFT)
                .key(&placement.instance)
                .into();
            // On a Mobile display only the clock stays as the bar becomes
            // the Control Center's header, whose own top row shows the
            // status.
            if mobile && placement.kind() != "clock" {
                applet = self.fading(&output.name, applet);
            }
            if !self.stays(placement.kind()) {
                applet = applet.overflow_priority(rank(lane, at, in_lane.len()));
                gives_way = true;
            }
            // Solid, a press on an applet never reaches the bar under it.
            pieces.push(Piece::Applet(
                Box::new(applet.input_region()),
                Some(placement.instance.clone()),
            ));
        }
        if !pieces
            .iter()
            .any(|piece| matches!(piece, Piece::Applet(_, Some(_))))
        {
            return None;
        }
        if gives_way {
            // At the lane's inner end, where its applets leave from, with a
            // Space there further in.
            let applets = pieces
                .iter()
                .enumerate()
                .filter(|(_, piece)| matches!(piece, Piece::Applet(..)))
                .map(|(at, _)| at);
            let at = if lane == Lane::End {
                applets.min()
            } else {
                applets.max().map(|last| last + 1)
            }
            .unwrap_or_default();
            let more = self.more_view(style, on_glass, output, lane, placed);
            let more = if mobile {
                self.fading(&output.name, more)
            } else {
                more
            };
            pieces.insert(at, Piece::Applet(Box::new(more.input_region()), None));
        }
        Some(self.runs(style, output, lane, look == Look::Floating, pieces))
    }

    fn runs(
        &self,
        style: &Style,
        output: &Output,
        lane: Lane,
        islands: bool,
        pieces: Vec<Piece>,
    ) -> View<Message> {
        let mut shown: Vec<View<Message>> = Vec::new();
        let mut run: (Vec<View<Message>>, Vec<Option<String>>) = (Vec::new(), Vec::new());
        let mut runs = 0;
        let mut end_run =
            |shown: &mut Vec<View<Message>>,
             (views, instances): &mut (Vec<View<Message>>, Vec<Option<String>>)| {
                if views.is_empty() {
                    return;
                }
                let (name, instances, number) =
                    (output.name.clone(), std::mem::take(instances), runs);
                runs += 1;
                let row = row(std::mem::take(views))
                    .on_overflow(move |left| {
                        Message::LeftOut(
                            name.clone(),
                            lane,
                            number,
                            left.iter()
                                .filter_map(|&at| instances.get(at).cloned().flatten())
                                .collect(),
                        )
                    })
                    .align(Align::Start, Align::Center);
                shown.push(if islands {
                    self.island(style, &output.name, row.into())
                        .collapse_when_empty()
                } else {
                    row.into()
                });
            };
        for piece in pieces {
            match piece {
                Piece::Applet(view, instance) => {
                    run.0.push(*view);
                    run.1.push(instance);
                }
                Piece::Space(width) => {
                    end_run(&mut shown, &mut run);
                    shown.push(empty().min_size(width, 0.0));
                }
            }
        }
        end_run(&mut shown, &mut run);
        row(shown).align(Align::Start, Align::Center).into()
    }

    fn space_width(output: &Output, instance: &str) -> f32 {
        meridian_applets::settings::SpaceWidth::of(&Self::panel(), instance)
            .along(output.width as f32)
    }

    /// Whether the applet of `kind` stays on a bar short of room: the
    /// kept ones, and Record while a recording runs, so the recording
    /// always shows on the bar.
    fn stays(&self, kind: &str) -> bool {
        KEPT.contains(&kind) || (kind == "record" && self.recording)
    }

    fn more_view(
        &self,
        style: &Style,
        on_glass: bool,
        output: &Output,
        lane: Lane,
        placed: &[Placement],
    ) -> View<Message> {
        let spot = Spot::more(&output.name, lane);
        let left: Vec<String> = self
            .left_out
            .iter()
            .filter(|((of, of_lane, _), _)| *of == output.name && *of_lane == lane)
            .flat_map(|(_, left)| left.iter().cloned())
            .collect();
        let open = self.open.as_ref().is_some_and(|open| {
            *open == spot || (open.output == output.name && left.contains(&open.instance))
        });
        let button = bar_button(
            on_glass,
            icon("view-more-horizontal-symbolic", ICON)
                .align(Align::Center, Align::Center)
                .into(),
            ICON_SIDES,
            open,
            self.button_height(&output.name),
        )
        .on_press(Message::More(output.name.clone(), lane))
        .opens_menu()
        .tooltip(tr!("more-applets"))
        .overflow_indicator()
        .key(&spot.instance);
        if !open || left.is_empty() {
            return button;
        }
        let listed = placed
            .iter()
            .filter(|placement| placement.lane == lane && left.contains(&placement.instance))
            .filter_map(|placement| {
                let spot = Spot {
                    output: output.name.clone(),
                    instance: placement.instance.clone(),
                };
                self.applet(style, true, &spot, placement, placed)
                    .map(|applet| applet.key(&placement.instance))
            });
        button
            .popover(
                Side::Bottom,
                menu_card(row(listed).spacing(LEFT_OUT_SPACING)),
            )
            .popover_offset(0.0, MENU_GAP)
            .on_popover_dismissed(Message::MenuClosed)
    }

    pub(super) fn menu_gap(&self, spot: &Spot) -> f32 {
        if self.is_left_out(spot) {
            MENU_PADDING + MENU_GAP
        } else {
            MENU_GAP
        }
    }

    pub(super) fn is_left_out(&self, spot: &Spot) -> bool {
        self.left_out
            .iter()
            .any(|((output, _, _), left)| *output == spot.output && left.contains(&spot.instance))
    }

    fn applet(
        &self,
        style: &Style,
        on_glass: bool,
        spot: &Spot,
        placement: &Placement,
        placed: &[Placement],
    ) -> Option<View<Message>> {
        let button =
            |content: View<Message>, sides: f32| self.button(on_glass, spot, content, sides);
        // On, on a pill in the accent, and told on to screen readers.
        let toggle = |content: View<Message>, on: bool| {
            let pill = bar_pill(content, PROGRAM_SIDES, self.button_height(&spot.output));
            let pill = if on {
                pill.chosen(on_glass)
            } else {
                pill.bar_control(on_glass, self.open.as_ref() == Some(spot))
            };
            pressable(spot, placed_on_bar(pill)).toggled(on)
        };
        let symbol = |name: &str| icon(name, ICON);
        let shown = match placement.kind() {
            "search" => button(symbol("system-search-symbolic").into(), ICON_SIDES)
                .opens_menu()
                .tooltip(tr!("search")),
            "clipboard" => button(symbol("edit-paste-symbolic").into(), PROGRAM_SIDES)
                .opens_menu()
                .tooltip(tr!("clipboard")),
            "workspaces" => self.switcher_view(on_glass, spot)?,
            "workspace-dots" => {
                if !self.shell.wayland.has_workspaces() {
                    return None;
                }
                let workspaces = self.shell.wayland.workspaces_on(Some(&spot.output));
                let output = spot.output.clone();
                let resting = spot.output.clone();
                let dots = dots::view(&workspaces, self.button_height(&spot.output), |name| {
                    Message::Rested(resting.clone(), name.to_owned())
                });
                button(dots, SIDES)
                    .accessible_name(tr!("workspaces"))
                    .on_wheel(move |dx, dy| {
                        Message::Wheel(output.clone(), if dy == 0.0 { dx } else { dy })
                    })
            }
            "window" => self.window_view(on_glass, spot)?,
            "clock" => {
                let time = if self.mobile_bar(&spot.output) {
                    self.growing(&spot.output, label(self.mobile_time()).font(FONT).into())
                } else {
                    label(self.clock_text(&placement.instance))
                        .font(FONT)
                        .into()
                };
                self.opening(spot, button(time, SIDES), || self.calendar_card())
            }
            "privacy" => self.privacy_view(spot, placed)?,
            "keyboard-layout" => self.layout_view(on_glass, spot)?,
            "on-screen-keyboard" => {
                let (available, shown) = self.keyboard;
                if !available {
                    return None;
                }
                toggle(symbol("input-keyboard-symbolic").into(), shown)
                    .tooltip(tr!("on-screen-keyboard"))
            }
            "keep-awake" => {
                if !self.shell.wayland.can_inhibit_idle() {
                    return None;
                }
                toggle(
                    symbol("keep-awake-symbolic").into(),
                    self.shell.wayland.kept_awake(),
                )
                .tooltip(tr!("keep-the-screen-on"))
            }
            "do-not-disturb" => {
                let quiet = Self::quiet();
                let name = if quiet {
                    "notifications-disabled-symbolic"
                } else {
                    "preferences-system-notifications-symbolic"
                };
                toggle(symbol(name).into(), quiet).tooltip(tr!("do-not-disturb"))
            }
            "record" => self.record_view(on_glass, spot),
            "system-monitor" => self.monitor_view(style, on_glass, spot, &placement.instance)?,
            "now-playing" => {
                let look = *self.looks.get(&placement.instance)?;
                let playback = &self.playback;
                if !playback.shows(look) {
                    return None;
                }
                let pill = playback.pill(look, now_playing::Size::Bar, PILL_HEIGHT);
                let card = || program::applet_card(playback.card());
                self.opening(spot, button(pill, NOW_PLAYING_SIDES), card)
            }
            "tray" => self.tray_view(on_glass, spot)?,
            "control-center" => self.center_view(style, on_glass, spot, placed),
            _ => self.program_view(on_glass, spot)?,
        };
        Some(shown)
    }

    pub(super) fn button(
        &self,
        on_glass: bool,
        spot: &Spot,
        content: View<Message>,
        sides: f32,
    ) -> View<Message> {
        let button = bar_button(
            on_glass,
            content,
            sides,
            self.open.as_ref() == Some(spot) && self.whole_on().is_none(),
            self.button_height(&spot.output),
        );
        pressable(spot, button)
    }

    pub(super) fn button_height(&self, output: &str) -> f32 {
        self.height(output) - BUTTON_MARGIN.top - BUTTON_MARGIN.bottom
    }

    fn opening(
        &self,
        spot: &Spot,
        button: View<Message>,
        card: impl FnOnce() -> View<Message>,
    ) -> View<Message> {
        let button = button.opens_menu();
        if self.open.as_ref() != Some(spot) {
            return button;
        }
        button
            .popover(Side::Bottom, card())
            .popover_offset(0.0, self.menu_gap(spot))
            .on_popover_dismissed(Message::MenuClosed)
    }

    fn monitor_view(
        &self,
        style: &Style,
        on_glass: bool,
        spot: &Spot,
        instance: &str,
    ) -> Option<View<Message>> {
        let choice = self.monitors.get(instance)?;
        let readout = system_monitor::readout(style, choice, &self.shell.monitor.history(), &FONT);
        let button = self.button(on_glass, spot, readout, PROGRAM_SIDES);
        let card = || {
            let history = self.shell.monitor.history();
            program::applet_card(system_monitor::card(style, &history))
        };
        Some(
            self.opening(spot, button, card)
                .tooltip(tr!("system-monitor")),
        )
    }

    fn window_view(&self, on_glass: bool, spot: &Spot) -> Option<View<Message>> {
        let window = self.focused()?;
        let (app, name) = self.app_of(&window);
        let panel = Self::panel();
        let mut content = Vec::new();
        if panel.window_icon {
            content.push(
                apps::face_of(app.as_ref(), std::slice::from_ref(&window))
                    .view(ICON)
                    .align(Align::Start, Align::Center),
            );
        }
        let shown_as = match panel.window_label {
            groups::WindowLabel::Title => Some(window.title.clone()),
            groups::WindowLabel::AppName => Some(name.clone()),
            groups::WindowLabel::None => None,
        };
        if let Some(text) = shown_as {
            content.push(
                label(text)
                    .font(FONT)
                    .ellipsize()
                    .max_text_width(WINDOW_NAME_WIDEST)
                    .align(Align::Start, Align::Center)
                    .into(),
            );
        }
        let button = self.button(
            on_glass,
            spot,
            row(content).spacing(WINDOW_SPACING).into(),
            SIDES,
        );
        Some(self.opening(spot, button, || {
            let (app, name) = self
                .window_menu
                .as_ref()
                .map_or((app, name), |opened_for| self.app_of(opened_for));
            let mut items = Vec::new();
            if app.is_some() {
                items.push(MenuItem::new(
                    tr!("new-window"),
                    Message::Chose(Choice::NewWindow),
                ));
            }
            items.push(MenuItem::new(
                tr!("quit-app", app = &name),
                Message::Chose(Choice::Quit),
            ));
            menu([items])
        }))
    }

    fn app_of(
        &self,
        window: &crate::wayland::Window,
    ) -> (Option<meridian_desktop::DesktopEntry>, String) {
        let app = self.shell.apps.for_app_id(&window.app_id);
        let name = app.as_ref().map_or_else(
            || {
                if window.app_id.is_empty() {
                    window.title.clone()
                } else {
                    window.app_id.clone()
                }
            },
            meridian_desktop::DesktopEntry::name,
        );
        (app, name)
    }

    fn layout_view(&self, on_glass: bool, spot: &Spot) -> Option<View<Message>> {
        let layouts = &self.layouts;
        if layouts.names.len() < 2 {
            return None;
        }
        let index = layouts.active.saturating_sub(1);
        let short = layouts.short.get(index).cloned().unwrap_or_default();
        let name = layouts.names.get(index).cloned().unwrap_or_default();
        let items: Vec<MenuItem<Message>> = (1u32..)
            .zip(&layouts.names)
            .map(|(number, name)| {
                MenuItem::new(name.clone(), Message::Chose(Choice::Layout(number)))
                    .checked(usize::try_from(number).is_ok_and(|number| number == layouts.active))
            })
            .collect();
        let content = label(short)
            .font(FONT)
            .centered()
            .min_size(LAYOUT_WIDTH, 0.0);
        let button = self.button(on_glass, spot, content.into(), LAYOUT_SIDES);
        Some(self.opening(spot, button, || menu([items])).tooltip(name))
    }

    fn privacy_view(&self, spot: &Spot, placed: &[Placement]) -> Option<View<Message>> {
        let streamed = is_streamed(&spot.output);
        let mut pill = self.privacy_pill(streamed, self.stop_recording(placed))?;
        if streamed || self.privacy.stoppable() {
            let mut items = Vec::new();
            if self.privacy.stoppable() {
                items.push(MenuItem::new(
                    tr!("stop-sharing"),
                    Message::Chose(Choice::StopSharing),
                ));
            }
            if streamed {
                items.push(MenuItem::new(
                    tr!("stop-streaming"),
                    Message::Chose(Choice::StopStreaming),
                ));
            }
            pill = pill.on_press(Message::Pressed(spot.output.clone(), spot.instance.clone()));
            pill = self.opening(spot, pill, || menu([items]));
        }
        Some(
            pill.margin(PRIVACY_MARGIN)
                .align(Align::Start, Align::Center),
        )
    }

    pub(super) fn privacy_pill(
        &self,
        streamed: bool,
        recording: Option<View<Message>>,
    ) -> Option<View<Message>> {
        let privacy = &self.privacy;
        let mut icons = Vec::new();
        let symbol = privacy_icon;
        // A sandboxed app is told by its id, and named here as its entry
        // under that id says.
        let apps = (privacy.recording.iter())
            .map(|app| {
                (self.shell.apps.for_app_id(app)).map_or_else(|| app.clone(), |entry| entry.name())
            })
            .collect::<Vec<_>>()
            .join(", ");
        let microphone = match (privacy.calling, apps.is_empty()) {
            (false, true) => None,
            (false, false) => Some(tr!("microphone-in-use-by-apps", apps = &apps)),
            (true, true) => Some(tr!("microphone-in-use-by-a-phone")),
            (true, false) => Some(tr!("microphone-in-use-by-a-phone-2", apps = &apps)),
        };
        if let Some(said) = microphone {
            icons.push(symbol("audio-input-microphone-symbolic", said));
        }
        if privacy.filming {
            icons.push(symbol("camera-web-symbolic", tr!("camera-in-use")));
        }
        if privacy.sharing_screen {
            icons.push(symbol("video-display-symbolic", tr!("screen-shared")));
        }
        if streamed {
            icons.push(symbol(
                "network-transmit-symbolic",
                tr!("streaming-this-session"),
            ));
        }
        if privacy.controlled {
            icons.push(symbol(
                "preferences-desktop-remote-desktop-symbolic",
                tr!("controlled-remotely"),
            ));
        }
        icons.extend(recording);
        if icons.is_empty() {
            return None;
        }
        Some(
            overlay![row(icons).spacing(PRIVACY_SPACING).margin(PRIVACY_PADDING)]
                .radius(f32::from(u8::MAX))
                .background(paint::WARNING)
                .foreground(paint::ON_WARNING)
                .focusable(false)
                .into(),
        )
    }

    pub(super) fn stop_recording(&self, placed: &[Placement]) -> Option<View<Message>> {
        let record_shows = placed.iter().any(|placement| placement.kind() == "record");
        (self.recording && !record_shows).then(|| {
            privacy_icon("media-playback-stop-symbolic", tr!("stop-recording"))
                .on_press(Message::Chose(Choice::StopRecording))
        })
    }

    pub(super) fn privacy_chip(&self, output: &Output) -> Option<Surface<Message>> {
        let recording = self
            .recording
            .then(|| privacy_icon("media-record-symbolic", tr!("recording-the-screen")));
        let pill = self.privacy_pill(is_streamed(&output.name), recording)?;
        let options = LayerOptions {
            layer: Layer::Overlay,
            anchor: Anchor::Top | Anchor::Right,
            exclusive_zone: -1,
            margins: [CHIP_MARGIN, CHIP_MARGIN, 0, 0],
            keyboard: KeyboardInteractivity::None,
            output: Some(output.name.clone()),
            namespace: "privacy-chip".to_owned(),
            passive: true,
            ..LayerOptions::default()
        };
        Some(layer(format!("privacy-chip:{}", output.name), options, pill).fading(Spring::QUICK))
    }

    fn record_view(&self, on_glass: bool, spot: &Spot) -> View<Message> {
        let record = icon("media-record-symbolic", ICON).align(Align::Center, Align::Center);
        let mut content: Vec<View<_>> = vec![if self.recording {
            record.foreground(paint::ERROR).into()
        } else {
            record.into()
        }];
        if self.recording {
            content.push(
                label(now_playing::time(
                    self.shell.screenshots.recorded_for().unwrap_or(0),
                ))
                .font(FONT)
                .align(Align::Start, Align::Center)
                .into(),
            );
        }
        let tooltip = if self.recording {
            tr!("stop-recording")
        } else {
            tr!("record-the-screen")
        };
        self.button(
            on_glass,
            spot,
            row(content).spacing(WINDOW_SPACING).into(),
            PROGRAM_SIDES,
        )
        .tooltip(tooltip)
    }

    fn program_view(&self, on_glass: bool, spot: &Spot) -> Option<View<Message>> {
        let applet = self.programs.get(&spot.instance)?;
        let program = applet.program();
        let named = apps::Face::named(program.icon());
        let face = named.view(ICON).align(Align::Center, Align::Center);
        // A symbolic icon asks for attention in the accent; a picture,
        // which keeps its colors, with the dock's dot in the accent under
        // it.
        let face = match (program.state().urgent, named) {
            (false, _) => face,
            (true, apps::Face::Picture(_)) => overlay![
                face,
                empty()
                    .min_size(URGENT_DOT, URGENT_DOT)
                    .radius(URGENT_DOT / 2.0)
                    .background(paint::ACCENT_TEXT)
                    .align(Align::Center, Align::Center)
                    .offset(0.0, f32::midpoint(ICON, URGENT_DOT) + URGENT_DOT_GAP),
            ]
            .into(),
            (true, _) => face.foreground(paint::ACCENT_TEXT),
        };
        let face = match program.gauge() {
            Some(gauge) => overlay![
                face,
                program::gauge(gauge, ICON, GAUGE)
                    .align(Align::Center, Align::Center)
                    .offset(0.0, f32::midpoint(ICON, GAUGE) + URGENT_DOT_GAP),
            ]
            .into(),
            None => face,
        };
        let mut content = vec![face];
        let state = program.state();
        if !state.label.is_empty() {
            let shown = |text: &str| label(text).font(FONT).align(Align::Start, Align::Center);
            content.push(if state.label_room.is_empty() {
                shown(&state.label).into()
            } else {
                overlay![shown(&state.label_room).opacity(0.0), shown(&state.label)].into()
            });
        }
        drop(state);
        let (output, instance) = (spot.output.clone(), spot.instance.clone());
        let wheeled = spot.instance.clone();
        let mut button = self
            .button(
                on_glass,
                spot,
                row(content).spacing(WINDOW_SPACING).into(),
                PROGRAM_SIDES,
            )
            .on_secondary_press(move |_, _| Message::Secondary(output.clone(), instance.clone()))
            .on_wheel(move |dx, dy| {
                Message::Program(wheeled.clone(), program::Event::Scrolled(dx, dy))
            })
            .opens_menu()
            .accessible_name(program.accessible_name());
        let tooltip = program.tooltip();
        if tooltip != program.name() {
            button = button.accessible_description(tooltip.clone());
        }
        button = button.tooltip(tooltip);
        if self.open.as_ref() == Some(spot)
            && let Some(popup) = applet.popup()
        {
            button = button
                .popover(Side::Bottom, popup)
                .popover_offset(0.0, self.menu_gap(spot))
                .on_popover_dismissed(Message::MenuClosed);
        }
        Some(button)
    }

    pub(super) fn pressed(&mut self, spot: Spot) {
        let kind = meridian_applets::kind(&spot.instance).to_owned();
        // What opens elsewhere closes the card it was pressed on.
        if matches!(kind.as_str(), "clipboard" | "record") && self.is_left_out(&spot) {
            self.menu_closed();
        }
        match kind.as_str() {
            "search" => self.application.activate(search_card::ACTION, None),
            "clipboard" => self.application.activate("clipboard-history", None),
            "workspace-dots" => session::tell_meridian("overview toggle"),
            "on-screen-keyboard" => {
                let switch = if self.keyboard.1 { "off" } else { "on" };
                session::tell_meridian(&format!("on-screen-keyboard {switch}"));
            }
            "keep-awake" => {
                let awake = !self.shell.wayland.kept_awake();
                self.shell.wayland.keep_awake(awake);
            }
            "do-not-disturb" => Self::set_quiet(!Self::quiet()),
            "record" => {
                if self.shell.screenshots.recording() {
                    self.shell.screenshots.stop_recording();
                } else {
                    self.shell.screenshots.open_to_record();
                }
            }
            "clock" => {
                self.show_today();
                self.open(spot);
            }
            "window" | "keyboard-layout" | "system-monitor" | "now-playing" | "privacy"
            | "control-center" => {
                self.open(spot);
            }
            _ => self.press_program(spot, 1),
        }
    }

    pub(super) fn middle(&mut self, spot: Spot) {
        if self.looks.contains_key(&spot.instance) {
            self.now_playing(now_playing::Event::Act(now_playing::Action::PlayPause));
        } else {
            self.press_program(spot, 2);
        }
    }

    pub(super) fn program_spot(&self, instance: &str) -> Option<Spot> {
        self.outputs.iter().find_map(|output| {
            self.placed
                .get(&output.name)?
                .iter()
                .any(|placement| placement.instance == instance)
                .then(|| Spot {
                    output: output.name.clone(),
                    instance: instance.to_owned(),
                })
        })
    }

    pub(super) fn press_program(&mut self, spot: Spot, button: u32) {
        let Some(popup) = self
            .programs
            .get(&spot.instance)
            .and_then(|applet| applet.press(button))
        else {
            return;
        };
        let instance = spot.instance.clone();
        self.open(spot);
        if let Some(applet) = self.programs.get_mut(&instance) {
            applet.opened(popup);
        }
    }

    pub(super) fn chose(&mut self, choice: Choice) {
        let window = self.window_menu.take();
        self.menu_closed();
        match choice {
            Choice::NewWindow => {
                if let Some(window) = window {
                    self.new_window(&window);
                }
            }
            Choice::Quit => {
                if let Some(window) = window {
                    self.quit_app(&window);
                }
            }
            Choice::Layout(number) => session::tell_meridian(&format!("keyboard-layout {number}")),
            Choice::StopSharing => self.privacy.stop_sharing(),
            Choice::StopStreaming => session::tell_meridian("stop-stream"),
            Choice::StopRecording => self.shell.screenshots.stop_recording(),
        }
    }
}

pub(super) fn bar_button(
    on_glass: bool,
    content: View<Message>,
    sides: f32,
    open: bool,
    tall: f32,
) -> View<Message> {
    placed_on_bar(bar_pill(content, sides, tall).bar_control(on_glass, open))
}

fn pressable(spot: &Spot, button: View<Message>) -> View<Message> {
    button
        .on_press(Message::Pressed(spot.output.clone(), spot.instance.clone()))
        .on_middle_press(Message::Middle(spot.output.clone(), spot.instance.clone()))
}

fn bar_pill(content: View<Message>, sides: f32, tall: f32) -> View<Message> {
    overlay![
        content
            .margin(Insets {
                top: 0.0,
                right: sides,
                bottom: 0.0,
                left: sides,
            })
            .align(Align::Center, Align::Center)
    ]
    .min_size(0.0, tall)
    .radius(tall / 2.0)
    .into()
}

fn placed_on_bar(pill: View<Message>) -> View<Message> {
    pill.focusable(false)
        .margin(BUTTON_MARGIN)
        .align(Align::Start, Align::Center)
}

fn rank(lane: Lane, at: usize, count: usize) -> u32 {
    let inward = u32::try_from(match lane {
        Lane::End => at,
        Lane::Start | Lane::Center => count - 1 - at,
    })
    .unwrap_or(u32::MAX / 4);
    match lane {
        Lane::End => 2 * inward,
        Lane::Start => 2 * inward + 1,
        Lane::Center => u32::MAX / 2 + inward,
    }
}

fn privacy_icon(name: &str, tooltip: String) -> View<Message> {
    icon(name, PRIVACY_ICON)
        .align(Align::Center, Align::Center)
        .tooltip(tooltip)
        .into()
}
