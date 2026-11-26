//! The slider a phone's volume keys show at the edge of its screen, in
//! place of the level over the dock: upright, filled from its round lower
//! end, where the volume's icon is, up to where it is set, and taking a
//! finger along it. Under it a mute button and one opening the Sound card.
//! It goes a moment after the last key or touch.

use meridian_i18n::tr;
use std::time::Duration;

use meridian_config::groups;
use meridian_toolkit::{
    Align, Anchor, Haptic, Insets, KeyboardInteractivity, Layer, LayerOptions, Paint, Phase, Role,
    Spring, Surface, Timer, Touch, View, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook,
    WidgetMaterial, column, empty, layer, overlay, paint, style::Tier, symbol,
};

use super::{Event, Slider, sound::volume_icon};
use crate::{
    bar::{Bars, Message},
    config,
    control_center::bus,
    motion,
};

const NAMESPACE: &str = "edge-volume";
/// How long it shows after the last key or touch.
const SHOWN_MSEC: u32 = 3000;
const ACROSS: f32 = 48.0;
const DOWN: f32 = 200.0;
const SYMBOL: f32 = 20.0;
const SPACING: f32 = 12.0;
const PADDING: f32 = 8.0;
const MARGIN: f32 = 12.0;
const TALL: f32 = DOWN + 2.0 * (ACROSS + SPACING + PADDING + MARGIN);

#[derive(Default)]
pub(super) struct EdgeVolume {
    output: Option<String>,
    shown: u64,
    hiding: Option<Timer>,
}

#[derive(Debug, Clone, Copy)]
pub(in crate::bar) enum Asked {
    Slide(f64, bool),
    Mute,
    More,
    Hide(u64),
}

impl Bars {
    pub(super) fn show_edge_volume(&mut self, output: String) {
        let edge = &mut self.center.edge;
        edge.output = Some(output);
        edge.shown += 1;
        let after = Duration::from_millis(u64::from(motion::at_speed(SHOWN_MSEC)));
        edge.hiding = Some(self.sender.after(
            after,
            Message::Center(Event::EdgeVolume(Asked::Hide(edge.shown))),
        ));
    }

    fn hide_edge_volume(&mut self) {
        let edge = &mut self.center.edge;
        edge.output = None;
        edge.hiding = None;
    }

    pub(super) fn edge_volume_asked(&mut self, asked: Asked) {
        let Some(output) = self.center.edge.output.clone() else {
            return;
        };
        match asked {
            Asked::Slide(share, held) => {
                let value = share * self.edge_top();
                self.slide(Slider::Volume, value, held);
                let audio = self.center.services.audio.as_ref();
                if value > 0.0 && bus::flag(audio, "Muted") {
                    self.toggle_mute(false);
                }
                self.show_edge_volume(output);
            }
            Asked::Mute => {
                self.toggle_mute(false);
                self.show_edge_volume(output);
            }
            Asked::More => {
                self.hide_edge_volume();
                self.open_sound_card(output);
            }
            Asked::Hide(shown) if shown == self.center.edge.shown => {
                // Not from under a finger.
                if matches!(self.center.held, Some((Slider::Volume, _))) {
                    self.show_edge_volume(output);
                } else {
                    self.hide_edge_volume();
                }
            }
            Asked::Hide(_) => {}
        }
    }

    fn edge_top(&self) -> f64 {
        let volume = self.center.volume().map_or(0.0, |(volume, _)| volume);
        Self::top_volume().max(volume)
    }

    fn edge_on_left() -> bool {
        config::get::<groups::Sound>().volume_slider_side == groups::Side::Left
    }

    pub(in crate::bar) fn edge_volume(&self) -> Option<Surface<Message>> {
        let output = self.center.edge.output.clone()?;
        let (volume, silent) = self.center.volume()?;
        let muted = bus::flag(self.center.services.audio.as_ref(), "Muted");
        let top = self.edge_top();
        let shown = self.slid(&Slider::Volume, if silent { 0.0 } else { volume });
        #[expect(clippy::cast_possible_truncation, reason = "levels are near 0 and 1")]
        let slider = slider(
            (shown / top) as f32,
            (1.0 / top) as f32,
            volume_icon(volume, silent),
        );
        let mute = round_button(
            "audio-volume-muted-symbolic",
            if muted { tr!("unmute") } else { tr!("mute") },
            muted,
            Asked::Mute,
        );
        let more = round_button(
            "view-more-horizontal-symbolic",
            tr!("sound"),
            false,
            Asked::More,
        );
        let panel = overlay![
            column![slider, mute, more]
                .spacing(SPACING)
                .margin(Insets::all(PADDING))
        ]
        .radius(ACROSS / 2.0 + PADDING)
        .part(Tier::Bar)
        .margin(Insets::all(MARGIN));
        let side = if Self::edge_on_left() {
            Anchor::Left
        } else {
            Anchor::Right
        };
        // A fifth of the way down, beside where most phones have their
        // volume keys, as far as it fits.
        let height = (self.outputs.iter())
            .find(|shown| shown.name == output)
            .map_or(0, |shown| shown.height);
        #[expect(clippy::cast_possible_truncation, reason = "a few hundred pixels")]
        let top = (height / 5).min(height - TALL as i32).max(0);
        Some(
            layer(
                NAMESPACE,
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: side | Anchor::Top,
                    // From the display's top, the bar's room or not.
                    exclusive_zone: -1,
                    margins: [top, 0, 0, 0],
                    keyboard: KeyboardInteractivity::None,
                    output: Some(output),
                    namespace: NAMESPACE.to_owned(),
                    ..LayerOptions::default()
                },
                panel,
            )
            .fading(Spring::QUICK),
        )
    }
}

fn slider(value: f32, normal: f32, icon: &str) -> View<Message> {
    let value = value.clamp(0.0, 1.0);
    let filled = |share: f32| ACROSS + (DOWN - ACROSS) * share;
    let mut parts = Vec::new();
    if value > normal {
        parts.push(
            empty()
                .min_size(ACROSS, filled(value))
                .radius(ACROSS / 2.0)
                .background(paint::DESTRUCTIVE)
                .align(Align::Fill, Align::End),
        );
    }
    parts.push(
        empty()
            .min_size(ACROSS, filled(value.min(normal)))
            .radius(ACROSS / 2.0)
            .background(paint::ACCENT)
            .align(Align::Fill, Align::End),
    );
    parts.push(
        overlay![
            symbol(icon, SYMBOL)
                .foreground(paint::ON_ACCENT)
                .align(Align::Center, Align::Center)
        ]
        .min_size(ACROSS, ACROSS)
        .align(Align::Fill, Align::End)
        .into(),
    );
    overlay(parts)
        .min_size(ACROSS, DOWN)
        .radius(ACROSS / 2.0)
        .background(Paint::Foreground(0.15))
        .on_touch(|touch| {
            let held = matches!(touch.phase, Phase::Down | Phase::Moved);
            Some(Message::Center(Event::EdgeVolume(Asked::Slide(
                f64::from(share_at(&touch)),
                held,
            ))))
        })
        .touch_haptic(|touch| {
            let share = share_at(touch);
            let moves = touch.phase != Phase::Down || !touch.slides_along();
            (moves && (share <= 0.0 || share >= 1.0)).then_some(Haptic::Control)
        })
        .role(Role::Slider)
        .adjustable(f64::from(value) * 100.0, (0.0, 100.0), 5.0, |percent| {
            Message::Center(Event::EdgeVolume(Asked::Slide(percent / 100.0, false)))
        })
        .into()
}

fn share_at(touch: &Touch) -> f32 {
    let along = (touch.height - ACROSS).max(f32::EPSILON);
    match touch.set_from {
        Some(from) if touch.slides_along() => from + (touch.from_y - touch.y) / along,
        _ => (touch.height - touch.y - ACROSS / 2.0) / along,
    }
    .clamp(0.0, 1.0)
}

fn round_button(icon: &str, tooltip: String, on: bool, asked: Asked) -> View<Message> {
    let button = overlay![symbol(icon, SYMBOL).align(Align::Center, Align::Center)]
        .min_size(ACROSS, ACROSS)
        .radius(ACROSS / 2.0);
    let button = if on {
        button
            .background(paint::ACCENT)
            .foreground(paint::ON_ACCENT)
    } else {
        button.control(true)
    };
    button
        .tooltip(tooltip)
        .on_press(Message::Center(Event::EdgeVolume(asked)))
        .into()
}
