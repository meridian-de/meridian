//! Streaming from a PC on the card, once one is paired: a tile whose circle
//! connects to the PC streamed from last, or shows a stream started, and a
//! page of the PCs paired with, to connect to, show or disconnect.

use meridian_locale::tr;
use meridian_toolkit::{Align, View, WidgetLayout, row, style::Style};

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
pub(in crate::bar) enum StreamEvent {
    Switch,
    Open,
    Pc(String),
    Disconnect(String),
}

fn heard(heard: StreamEvent) -> Message {
    Message::Center(Event::Stream(heard))
}

const ROW_SPACING: f32 = 5.0;

impl Bars {
    pub(super) fn stream_shows(&self) -> bool {
        !self.shell.streams.pcs().is_empty()
    }

    pub(super) fn stream_heard(&mut self, event: StreamEvent) {
        let streams = std::rc::Rc::clone(&self.shell.streams);
        match event {
            StreamEvent::Switch => {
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
            StreamEvent::Open => self.turn_to(Page::Stream),
            StreamEvent::Pc(key) => {
                self.menu_closed();
                streams.connect(&key);
            }
            StreamEvent::Disconnect(key) => streams.disconnect(&key),
        }
    }

    pub(super) fn stream_view(&self, size: Size) -> View<Message> {
        let pcs = self.shell.streams.pcs();
        let started: Vec<_> = pcs.iter().filter(|(_, state)| state.is_some()).collect();
        let subtitle = match started.as_slice() {
            [] => tr!("off"),
            [(machine, _)] => machine.name.clone(),
            many => tr!("count-pcs", count = many.len()),
        };
        switch_tile(
            super::controls::CARD_TILES,
            &Switchable {
                tinted: super::Center::tints(),
                icon: "video-display-symbolic",
                title: tr!("stream"),
                subtitle,
                on: !started.is_empty(),
                waiting: started
                    .iter()
                    .any(|(_, state)| *state == Some(State::Connecting)),
            },
            size,
            heard(StreamEvent::Switch),
            heard(StreamEvent::Open),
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
                        tr!("pc-connecting", pc = &machine.name)
                    }
                    Some(State::Lost) => tr!("pc-lost", pc = &machine.name),
                    Some(State::Playing) | None => machine.name.clone(),
                };
                let key = machine.key().to_owned();
                let pc = choice(
                    style,
                    Some("video-display-symbolic"),
                    &text,
                    state.is_some(),
                    heard(StreamEvent::Pc(key.clone())),
                );
                if state.is_none() {
                    return pc;
                }
                row![
                    pc.expand_width(),
                    circle(
                        "window-close-symbolic",
                        tr!("disconnect"),
                        heard(StreamEvent::Disconnect(key)),
                    )
                    .align(Align::End, Align::Center),
                ]
                .spacing(ROW_SPACING)
                .into()
            })
            .collect();
        page(&tr!("stream"), None, Message::Center(Event::Back), list)
    }
}
