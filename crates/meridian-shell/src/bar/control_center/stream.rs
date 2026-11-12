//! Streaming from a PC on the card, once one is paired: a tile whose circle
//! connects to the PC streamed from last, or shows a stream started, and a
//! page of the PCs paired with, to connect to, show or disconnect.

use meridian_i18n::{gettext, gettext_f, ngettext_f};
use meridian_toolkit::{Align, View, row, style::Style};

use super::{
    Event, Page,
    controls::{Switchable, switch_tile},
    parts::{choice, circle, page},
};
use crate::{
    bar::{Bars, Message},
    control_center::layout::Size,
    streams::State,
};

#[derive(Clone)]
pub(in crate::bar) enum Heard {
    Switch,
    Open,
    Pc(String),
    Disconnect(String),
}

fn heard(heard: Heard) -> Message {
    Message::Center(Event::Stream(heard))
}

const ROW_SPACING: f32 = 5.0;

impl Bars {
    pub(super) fn stream_shows(&self) -> bool {
        !self.shell.streams.pcs().is_empty()
    }

    pub(super) fn stream_heard(&mut self, event: Heard) {
        let streams = std::rc::Rc::clone(&self.shell.streams);
        match event {
            Heard::Switch => {
                let pcs = streams.pcs();
                let started = pcs.iter().find(|(_, state)| state.is_some());
                let last = streams.last();
                let key = started
                    .map(|(machine, _)| machine.key().to_owned())
                    .or(last)
                    .or_else(|| pcs.first().map(|(machine, _)| machine.key().to_owned()));
                if let Some(key) = key {
                    self.menu_closed();
                    streams.connect(&key);
                }
            }
            Heard::Open => self.turn_to(Page::Stream),
            Heard::Pc(key) => {
                self.menu_closed();
                streams.connect(&key);
            }
            Heard::Disconnect(key) => streams.disconnect(&key),
        }
    }

    pub(super) fn stream_view(&self, style: &Style, size: Size) -> View<Message> {
        let pcs = self.shell.streams.pcs();
        let started: Vec<_> = pcs.iter().filter(|(_, state)| state.is_some()).collect();
        let subtitle = match started.as_slice() {
            [] => gettext("Off"),
            [(machine, _)] => machine.name.clone(),
            many => ngettext_f(
                "{count} PCs",
                "{count} PCs",
                u32::try_from(many.len()).unwrap_or(u32::MAX),
                &[("count", &many.len().to_string())],
            ),
        };
        switch_tile(
            style,
            self.tiles(),
            &Switchable {
                tinted: self.center.tints(),
                icon: "video-display-symbolic",
                title: gettext("Stream"),
                subtitle,
                on: !started.is_empty(),
                waiting: started
                    .iter()
                    .any(|(_, state)| *state == Some(State::Connecting)),
            },
            size,
            heard(Heard::Switch),
            heard(Heard::Open),
        )
    }

    pub(super) fn stream_page(&self, style: &Style) -> View<Message> {
        let list = self
            .shell
            .streams
            .pcs()
            .into_iter()
            .map(|(machine, state)| {
                let text = match state {
                    Some(State::Connecting) => {
                        gettext_f("{pc} · Connecting", &[("pc", &machine.name)])
                    }
                    Some(State::Lost) => gettext_f("{pc} · Lost", &[("pc", &machine.name)]),
                    Some(State::Playing) | None => machine.name.clone(),
                };
                let key = machine.key().to_owned();
                let pc = choice(
                    style,
                    Some("video-display-symbolic"),
                    &text,
                    state.is_some(),
                    heard(Heard::Pc(key.clone())),
                );
                if state.is_none() {
                    return pc;
                }
                row([
                    pc.expand(true, false),
                    circle(
                        style,
                        "window-close-symbolic",
                        gettext("Disconnect"),
                        heard(Heard::Disconnect(key)),
                    )
                    .align(Align::End, Align::Center),
                ])
                .spacing(ROW_SPACING)
            })
            .collect();
        page(
            style,
            &gettext("Stream"),
            None,
            Message::Center(Event::Back),
            list,
        )
    }
}
