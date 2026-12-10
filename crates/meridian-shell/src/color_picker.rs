//! The color picker: meridian's crosshair until a click, then a card at
//! the pointer with the color clicked and a row for each way of writing
//! it. Enter or a click puts a row on the clipboard; Escape or a click
//! anywhere else closes the card with nothing copied.

use std::{cell::Cell, rc::Rc};

use meridian_toolkit::{
    Align, Context, Font, Insets, Sender, View, WidgetInput, WidgetLayout, WidgetLook,
    canvas::Color,
    column, label, row,
    style::Choices,
    surface::{Component, Running, Surface},
    swatch,
};

use crate::{
    Shell, color,
    picker::{self, At},
};

const ACTION: &str = "pick-color";
const WIDTH: f32 = 320.0;
const SWATCH: f32 = 56.0;
const SWATCH_RADIUS: f32 = 14.0;
const SWATCH_GAP: f32 = 8.0;
/// A notation's name: its font, how faint, how wide at least, and how far
/// from what it names.
const NOTATION_FONT: Font = Font::HEADING.size(9.17);
const NOTATION_OPACITY: f32 = 0.6;
const NOTATION_WIDTH: f32 = 56.0;
const NOTATION_GAP: f32 = 12.0;
const NOTATIONS: [(&str, &str); 6] = [
    ("HEX", "hex"),
    ("RGB", "rgb"),
    ("HSL", "hsl"),
    ("HSV", "hsv"),
    ("OKLCH", "oklch"),
    ("CMYK", "cmyk"),
];

struct Picked {
    color: Color,
    written: Vec<String>,
}

pub struct ColorPicker {
    app: Running<Card>,
    picking: Cell<bool>,
}

impl ColorPicker {
    pub fn new(shell: &Rc<Shell>, application: &crate::actions::Actions) -> Rc<Self> {
        let picker = Rc::new(Self {
            app: Running::new(&shell.display, |sender| Card {
                shell: Rc::clone(shell),
                sender,
                open: None,
                opened: 0,
            }),
            picking: Cell::new(false),
        });
        let weak = Rc::downgrade(&picker);
        application.add(ACTION, None, move |_| {
            if let Some(picker) = weak.upgrade() {
                picker.pick();
            }
        });
        picker
    }

    fn pick(self: &Rc<Self>) {
        if self.picking.replace(true) {
            return;
        }
        self.app.sender().send(Message::Close);
        let weak = Rc::downgrade(self);
        meridian_loop::spawn(async move {
            let answer = meridian_control::ask(&["color"]).await;
            let at = picker::pointer().await;
            let Some(picker) = weak.upgrade() else {
                return;
            };
            picker.picking.set(false);
            match answer
                .map_err(PickError::from)
                .and_then(|answer| picked_of(&answer))
            {
                Ok(Some(found)) => picker.app.sender().send(Message::Show(at, Rc::new(found))),
                // Given up on.
                Ok(None) => {}
                Err(error) => tracing::warn!("no colour picked: {error}"),
            }
        });
    }
}

#[derive(Clone)]
enum Message {
    Show(At, Rc<Picked>),
    Focused(usize, bool),
    Copy(usize),
    Close,
}

struct Open {
    at: At,
    picked: Rc<Picked>,
    chosen: usize,
}

struct Card {
    shell: Rc<Shell>,
    sender: Sender<Message>,
    open: Option<Open>,
    opened: u64,
}

impl Card {
    fn close(&mut self) {
        if self.open.take().is_some() {
            self.shell.overlays.closed(ACTION);
        }
    }
}

impl Component for Card {
    type Message = Message;

    fn choices(&self, session: Choices) -> Choices {
        session.for_shell()
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::Show(at, picked) => {
                let sender = self.sender.clone();
                self.shell
                    .overlays
                    .opening(ACTION, move || sender.send(Message::Close));
                self.open = Some(Open {
                    at,
                    picked,
                    chosen: 0,
                });
                self.opened += 1;
            }
            Message::Focused(index, true) => {
                if let Some(open) = &mut self.open {
                    open.chosen = index;
                }
            }
            Message::Focused(_, false) => {}
            Message::Copy(index) => {
                let written = self
                    .open
                    .as_ref()
                    .and_then(|open| open.picked.written.get(index));
                if let Some(written) = written {
                    self.shell.wayland.copy(written);
                }
                self.close();
            }
            Message::Close => self.close(),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        let Some(open) = &self.open else {
            return Vec::new();
        };
        let rows = NOTATIONS.iter().zip(&open.picked.written).enumerate().map(
            |(index, ((notation, _), written))| {
                let shown = row![
                    label(*notation)
                        .font(NOTATION_FONT)
                        .opacity(NOTATION_OPACITY)
                        .min_size(NOTATION_WIDTH, 0.0)
                        .align(Align::Start, Align::Center)
                        .margin(Insets {
                            right: NOTATION_GAP,
                            ..Insets::default()
                        }),
                    label(written.clone())
                        .font(Font::BODY.tabular())
                        .ellipsize()
                        .expand_width()
                        .align(Align::Start, Align::Center),
                ];
                let line = picker::row(shown.into(), index == open.chosen)
                    .on_press(Message::Copy(index))
                    .on_focus(move |focused| Message::Focused(index, focused));
                if index == open.chosen {
                    line.autofocus()
                } else {
                    line
                }
            },
        );
        let patch: View<Message> = swatch(open.picked.color)
            .min_size(0.0, SWATCH)
            .radius(SWATCH_RADIUS)
            .margin(Insets {
                bottom: SWATCH_GAP,
                ..Insets::default()
            });
        let card = picker::card(
            WIDTH,
            column![patch, column(rows).arrow_navigation()].into(),
        );
        vec![picker::surface(
            "color-picker",
            self.opened,
            &open.at,
            card,
            Message::Close,
        )]
    }
}

#[derive(Debug, thiserror::Error)]
enum PickError {
    #[error(transparent)]
    Ask(#[from] meridian_control::AskError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("meridian answered {0}")]
    Unexpected(String),
}

fn picked_of(answer: &str) -> Result<Option<Picked>, PickError> {
    let answer: serde_json::Value = serde_json::from_str(answer)?;
    if answer["ok"] != true {
        return Ok(None);
    }
    let unexpected = || PickError::Unexpected(answer.to_string());
    let color = answer["color"]
        .as_str()
        .and_then(color::parse)
        .ok_or_else(unexpected)?;
    let written = NOTATIONS
        .iter()
        .map(|(_, name)| answer["formats"][name].as_str().map(str::to_owned))
        .collect::<Option<_>>()
        .ok_or_else(unexpected)?;
    Ok(Some(Picked { color, written }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_gives_the_colour_and_each_notation_in_order() {
        let answer = r##"{"ok":true,"color":"#3584e4","formats":{"cmyk":"cmyk(77%, 42%, 0%, 11%)","hex":"#3584e4","hsl":"hsl(213, 76%, 55%)","hsv":"hsv(213, 77%, 89%)","oklch":"oklch(61.4% 0.164 255.3)","rgb":"rgb(53, 132, 228)"}}"##;
        let picked = picked_of(answer).unwrap().unwrap();
        assert_eq!(Some(picked.color), color::parse("#3584e4"));
        assert_eq!(
            picked.written,
            [
                "#3584e4",
                "rgb(53, 132, 228)",
                "hsl(213, 76%, 55%)",
                "hsv(213, 77%, 89%)",
                "oklch(61.4% 0.164 255.3)",
                "cmyk(77%, 42%, 0%, 11%)"
            ]
        );
        assert!(
            picked_of(r#"{"ok":false,"error":"given up"}"#)
                .unwrap()
                .is_none()
        );
        assert!(picked_of(r##"{"ok":true,"color":"#3584e4"}"##).is_err());
    }
}
