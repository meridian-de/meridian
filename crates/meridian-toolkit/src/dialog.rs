//! What a window shows over what is in it for a moment: a dialog on a
//! sheet, an alert asking for an answer, and a toast telling of something
//! done, with the shade dimming the window under the first two.

use meridian_canvas::Point;
use meridian_style::{Scheme, Style};

use crate::view::{
    Align, BoxShadow, HEADING_FONT, Paint, Sides, TITLE_FONT, View, column, empty, icon, label,
    overlay, row,
};

const SHEET_RADIUS: f32 = 15.0;
const ALERT_RADIUS: f32 = 18.0;
const ALERT_WIDTH: f32 = 372.0;
const ALERT_SIDES: f32 = 24.0;
const ALERT_TOP: f32 = 32.0;
const ANSWER: f32 = 44.0;
const ANSWER_RADIUS: f32 = 12.0;
const ANSWER_SPACING: f32 = 12.0;
const DIALOG_HEADER: f32 = 47.0;
const CLOSE: f32 = 24.0;
const TOAST: f32 = 40.0;
const TOAST_BOTTOM: f32 = 24.0;
const TOAST_SIDES: f32 = 12.0;
const TOAST_BACKGROUND: [f32; 4] = [80.0 / 255.0, 80.0 / 255.0, 83.0 / 255.0, 1.0];

/// How an alert's answer looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Plain,
    /// The one most asked for, in the accent.
    Suggested,
    /// One that loses something, in red.
    Destructive,
}

/// The window shaded under a dialog, which takes presses meant for what
/// is under it, telling `dismissed` of one.
pub fn shade<M: Clone>(style: &Style, dismissed: Option<M>) -> View<M> {
    let alpha = match style.scheme {
        Scheme::Light => 0.14,
        Scheme::Dark => 0.5,
    };
    let shade = empty()
        .expand(true, true)
        .fill([0.0, 0.0, 0.024, alpha])
        .solid();
    match dismissed {
        Some(dismissed) => shade.on_press(dismissed),
        None => shade,
    }
}

fn sheet<M>(style: &Style, radius: f32, content: View<M>) -> View<M> {
    overlay([content])
        .radius(radius)
        .clip()
        .fill(style.dialog.background)
        .foreground(style.dialog.foreground)
        .box_shadow(BoxShadow {
            offset: Point::default(),
            blur: 14.0,
            spread: 2.0,
            color: [0.0, 0.0, 0.024, 0.13],
            inset: false,
        })
        .solid()
        .align(Align::Center, Align::Center)
}

/// A dialog titled `title` over `content`, `width` wide, a button closing
/// it telling `close`.
pub fn dialog<M: Clone>(
    style: &Style,
    title: impl Into<String>,
    width: f32,
    close: M,
    content: View<M>,
) -> View<M> {
    let close = overlay([icon("window-close-symbolic", 16.0).align(Align::Center, Align::Center)])
        .least(CLOSE, CLOSE)
        .radius(CLOSE / 2.0)
        .fill(Paint::Current(0.1))
        .hovered_fill(Paint::Current(0.15))
        .pressed_fill(Paint::Current(0.3))
        .on_press(close)
        .align(Align::End, Align::Center)
        .margin(Sides {
            right: 12.0,
            ..Sides::default()
        })
        .key("close");
    let header = overlay([
        label(title)
            .font(HEADING_FONT)
            .ellipsize()
            .align(Align::Center, Align::Center)
            .margin(Sides {
                left: 48.0,
                right: 48.0,
                ..Sides::default()
            }),
        close,
    ])
    .least(0.0, DIALOG_HEADER)
    .key("header");
    sheet(
        style,
        SHEET_RADIUS,
        column([header, content.expand(true, true).key("content")]).least(width, 0.0),
    )
}

/// An alert: `heading` over `body`, then `extra` if there is some, then
/// its `answers` side by side, each telling its message.
pub fn alert<M: Clone>(
    style: &Style,
    heading: impl Into<String>,
    body: impl Into<String>,
    extra: Option<View<M>>,
    answers: Vec<(String, Answer, M)>,
) -> View<M> {
    let (heading, body) = (heading.into(), body.into());
    let mut message = Vec::new();
    if !heading.is_empty() {
        message.push(label(heading).font(TITLE_FONT).centred().key("heading"));
    }
    if !body.is_empty() {
        message.push(label(body).centred().key("body"));
    }
    if let Some(extra) = extra {
        message.push(extra.margin(Sides {
            top: 8.0,
            ..Sides::default()
        }));
    }
    let message = column(message).spacing(10.0).margin(Sides {
        top: ALERT_TOP,
        right: ALERT_SIDES,
        bottom: 9.0,
        left: ALERT_SIDES,
    });
    let last = answers.len().saturating_sub(1);
    let answers = row(answers
        .into_iter()
        .enumerate()
        .map(|(at, (text, look, pressed))| {
            let button = overlay([label(text)
                .font(HEADING_FONT)
                .ellipsize()
                .align(Align::Center, Align::Center)])
            .least(0.0, ANSWER)
            .radius(ANSWER_RADIUS)
            .fill(Paint::Current(0.1))
            .hovered_fill(Paint::Current(0.15))
            .pressed_fill(Paint::Current(0.3))
            .on_press(pressed)
            .expand(true, false)
            .key(("answer", at));
            let button = match look {
                Answer::Plain => button,
                Answer::Suggested => button.foreground(style.accent.color),
                Answer::Destructive => button.foreground(style.destructive.color),
            };
            if at == last {
                button.autofocus()
            } else {
                button
            }
        }))
    .homogeneous()
    .spacing(ANSWER_SPACING)
    .margin(Sides {
        top: 12.0,
        right: ALERT_SIDES,
        bottom: ALERT_SIDES,
        left: ALERT_SIDES,
    });
    sheet(
        style,
        ALERT_RADIUS,
        column([message.key("message"), answers.key("answers")]).least(ALERT_WIDTH, 0.0),
    )
}

/// A toast along the bottom of the window telling `text`, closed by its
/// button telling `dismissed`.
pub fn toast<M: Clone>(text: impl Into<String>, dismissed: M) -> View<M> {
    let close = overlay([icon("window-close-symbolic", 16.0).align(Align::Center, Align::Center)])
        .least(28.0, 28.0)
        .radius(14.0)
        .hovered_fill(Paint::Current(0.15))
        .pressed_fill(Paint::Current(0.3))
        .on_press(dismissed)
        .key("close");
    overlay([row([
        label(text)
            .wrap()
            .align(Align::Start, Align::Center)
            .expand(true, false)
            .margin(Sides {
                left: 6.0,
                right: 6.0,
                ..Sides::default()
            }),
        close,
    ])
    .spacing(6.0)
    .margin(Sides {
        top: 6.0,
        right: 6.0,
        bottom: 6.0,
        left: 12.0,
    })])
    .least(0.0, TOAST)
    .radius(TOAST / 2.0)
    .fill(TOAST_BACKGROUND)
    .foreground([1.0, 1.0, 1.0, 1.0])
    .box_shadow(BoxShadow {
        offset: Point { x: 0.0, y: 1.0 },
        blur: 3.0,
        spread: 1.0,
        color: [0.0, 0.0, 0.024, 0.07],
        inset: false,
    })
    .align(Align::Center, Align::End)
    .margin(Sides {
        top: TOAST_SIDES,
        right: TOAST_SIDES,
        bottom: TOAST_BOTTOM,
        left: TOAST_SIDES,
    })
}
