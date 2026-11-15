//! The card the edge slider's "..." opens in the middle of a phone's
//! screen, over the rest dimmed: the output's volume over the outputs to
//! choose from, the input's level over the inputs, and the volume of each
//! app playing. A tap beside it, Escape or going home closes it.

use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Anchor, Axis, KeyboardInteractivity, Keysym, Layer, LayerOptions, Spring, Surface, View,
    WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, column, label, layer, overlay, row,
    scroll,
    style::{Style, Tier},
};

use super::{
    CARD_PADDING, CARD_RADIUS, Event, SPACING,
    parts::{PAGE_TITLE_FONT, heading},
    sound::{ROW_SPACING, slider_tile},
};
use crate::{
    bar::{Bars, Message},
    control_center::bus,
};

const NAMESPACE: &str = "sound-card";
const DIMMED: f32 = 0.35;
const EDGE: f32 = 24.0;
const TITLE: f32 = 34.0;
const LIST_SPACING: f32 = 4.0;

#[derive(Default)]
pub(super) struct SoundCard {
    output: Option<String>,
    opened: u64,
}

impl Bars {
    pub(super) fn open_sound_card(&mut self, output: String) {
        let card = &mut self.center.sound_card;
        if card.output.replace(output).is_none() {
            card.opened += 1;
        }
        let sender = self.sender.clone();
        self.shell.overlays.opening(NAMESPACE, move || {
            sender.send(Message::Center(Event::CloseSoundCard));
        });
    }

    pub(super) fn close_sound_card(&mut self) {
        if self.center.sound_card.output.take().is_some() {
            self.shell.overlays.closed(NAMESPACE);
        }
    }

    pub(super) fn sound_card_open(&self) -> bool {
        self.center.sound_card.output.is_some()
    }

    pub(in crate::bar) fn sound_card(&self, style: &Style) -> Option<Surface<Message>> {
        let output = self.center.sound_card.output.clone()?;
        let (volume, silent) = self.center.volume()?;
        let audio = self.center.services.audio.as_ref();
        let tile = |controls: Vec<View<Message>>| {
            slider_tile(
                self.tiles(),
                vec![row(controls).spacing(ROW_SPACING).into()],
            )
        };
        let mut list = vec![
            heading(&gettext("Output"), None),
            tile(self.output_controls(volume, silent)),
        ];
        let outputs = self.device_choices(style, false);
        if outputs.len() > 1 {
            list.extend(outputs);
        }
        if bus::flag(audio, "HasInput") {
            list.push(heading(&gettext("Input"), None));
            list.push(tile(self.input_controls()));
            let inputs = self.device_choices(style, true);
            if inputs.len() > 1 {
                list.extend(inputs);
            }
        }
        list.extend(self.app_levels());
        let shown = self.outputs.iter().find(|shown| shown.name == output);
        #[expect(clippy::cast_precision_loss, reason = "heights of a display")]
        let height = shown.map_or(0.0, |shown| shown.height as f32);
        let most = height - 2.0 * EDGE - CARD_PADDING.top - CARD_PADDING.bottom - TITLE - SPACING;
        let width = self.card_across(&output);
        let card = overlay![
            column![
                label(gettext("Sound"))
                    .font(PAGE_TITLE_FONT)
                    .ellipsize()
                    .min_size(0.0, TITLE)
                    .align(Align::Start, Align::Center),
                scroll(Axis::Down, column(list).spacing(LIST_SPACING))
                    .max_content_size(most.max(0.0)),
            ]
            .spacing(SPACING)
            .margin(CARD_PADDING)
        ]
        .min_size(width, 0.0)
        .max_width(width)
        .radius(CARD_RADIUS)
        .part(Tier::Card)
        .absorbs_presses()
        .align(Align::Center, Align::Center);
        let close = Message::Center(Event::CloseSoundCard);
        let root = overlay![card]
            .background([0.0, 0.0, 0.0, DIMMED])
            .on_press(close.clone())
            .on_key(move |keystroke| {
                (keystroke.pressed && keystroke.keysym == Keysym::Escape).then(|| close.clone())
            });
        Some(
            layer(
                (NAMESPACE, self.center.sound_card.opened),
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
                    exclusive_zone: -1,
                    keyboard: KeyboardInteractivity::Exclusive,
                    output: Some(output),
                    namespace: NAMESPACE.to_owned(),
                    ..LayerOptions::default()
                },
                root,
            )
            .fading(Spring::QUICK),
        )
    }
}
