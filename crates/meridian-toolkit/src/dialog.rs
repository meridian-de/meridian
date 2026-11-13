//! What a window shows over what is in it for a moment: a dialog on a
//! sheet, an alert asking for an answer, and a toast telling of something
//! done, and a choice of colors, with the shade dimming the window under
//! all but the toast.

use crate::Widget;
use crate::i18n::gettext;
use meridian_canvas::Point;
use meridian_style::{DISABLED, Scheme};

use crate::paint;

use crate::access::Role;
use crate::view::{
    Align, BoxShadow, HEADING_FONT, Keysym, Paint, Sides, TITLE_FONT, View, column, empty, entry,
    grid, icon, label, overlay, row,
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
const FORM_BUTTON: f32 = 34.0;
const FORM_BUTTON_RADIUS: f32 = 9.0;
const TOAST: f32 = 40.0;
const TOAST_BOTTOM: f32 = 24.0;
const TOAST_SIDES: f32 = 12.0;
const TOAST_BACKGROUND: [f32; 4] = [80.0 / 255.0, 80.0 / 255.0, 83.0 / 255.0, 1.0];
const PALETTE: [[u32; 5]; 9] = [
    [0x99c1f1, 0x62a0ea, 0x3584e4, 0x1c71d8, 0x1a5fb4],
    [0x8ff0a4, 0x57e389, 0x33d17a, 0x2ec27e, 0x26a269],
    [0xf9f06b, 0xf8e45c, 0xf6d32d, 0xf5c211, 0xe5a50a],
    [0xffbe6f, 0xffa348, 0xff7800, 0xe66100, 0xc64600],
    [0xf66151, 0xed333b, 0xe01b24, 0xc01c28, 0xa51d2d],
    [0xdc8add, 0xc061cb, 0x9141ac, 0x813d9c, 0x613583],
    [0xcdab8f, 0xb5835a, 0x986a44, 0x865e3c, 0x63452c],
    [0xffffff, 0xf6f5f4, 0xdeddda, 0xc0bfbc, 0x9a9996],
    [0x77767b, 0x5e5c64, 0x3d3846, 0x241f31, 0x000000],
];
const SWATCH: f32 = 36.0;
const SWATCH_SPACING: f32 = 6.0;

/// How an alert's answer looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Plain,
    /// The one most asked for, filled with the accent.
    Suggested,
    /// One that loses something, filled with red.
    Destructive,
}

/// The window shaded under a dialog, which takes presses meant for what
/// is under it, telling `dismissed` of one.
pub fn shade<M: Clone>(dismissed: Option<M>) -> View<M> {
    let shade = empty()
        .expand(true, true)
        .fill(Paint::styled(|style| {
            Paint::Color(match style.scheme {
                Scheme::Light => [0.0, 0.0, 0.024, 0.14],
                Scheme::Dark => [0.0, 0.0, 0.024, 0.5],
            })
        }))
        .solid()
        .hidden_from_access();
    match dismissed {
        Some(dismissed) => shade.on_press(dismissed),
        None => shade,
    }
}

fn sheet<M>(radius: f32, content: View<M>) -> View<M> {
    crate::overlay![content]
        .radius(radius)
        .clip()
        .fill(paint::WINDOW)
        .foreground(paint::ON_WINDOW)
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
    title: impl Into<String>,
    width: f32,
    close: M,
    content: impl Into<View<M>>,
) -> View<M> {
    let content = content.into();
    let title: String = title.into();
    let close =
        crate::overlay![icon("window-close-symbolic", 16.0).align(Align::Center, Align::Center)]
            .accessible_name(gettext("Close"))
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
    let header = crate::overlay![
        label(title.clone())
            .font(HEADING_FONT)
            .ellipsize()
            .align(Align::Center, Align::Center)
            .margin(Sides {
                left: 48.0,
                right: 48.0,
                ..Sides::default()
            }),
        close,
    ]
    .least(0.0, DIALOG_HEADER)
    .key("header");
    sheet(
        SHEET_RADIUS,
        crate::column![header, content.expand(true, true).key("content")]
            .least(width, 0.0)
            .most_across(width)
            .into(),
    )
    .role(Role::Dialog)
    .accessible_name(title)
    .modal()
}

/// A dialog titled `title` over `content`, `width` wide, asking for
/// something to be filled in: `cancel` at the start of its header, telling
/// its message, and the suggested `confirm` at the end, pressed only while
/// it has one.
pub fn form_dialog<M: Clone>(
    title: impl Into<String>,
    width: f32,
    cancel: (String, M),
    confirm: (String, Option<M>),
    content: impl Into<View<M>>,
) -> View<M> {
    let content = content.into();
    let button = |text: String| {
        crate::overlay![
            label(text)
                .font(HEADING_FONT)
                .align(Align::Center, Align::Center)
                .margin(Sides {
                    left: 10.0,
                    right: 10.0,
                    ..Sides::default()
                })
        ]
        .least(0.0, FORM_BUTTON)
        .radius(FORM_BUTTON_RADIUS)
    };
    let cancel = button(cancel.0)
        .fill(Paint::Current(0.1))
        .hovered_fill(Paint::Current(0.15))
        .pressed_fill(Paint::Current(0.3))
        .on_press(cancel.1)
        .key("cancel");
    let confirm = match confirm.1 {
        Some(pressed) => button(confirm.0).chosen(false).on_press(pressed),
        None => button(confirm.0)
            .chosen(false)
            .sensitive(false)
            .opacity(DISABLED),
    }
    .key("confirm");
    let title: String = title.into();
    let header = crate::overlay![
        label(title.clone())
            .font(HEADING_FONT)
            .ellipsize()
            .align(Align::Center, Align::Center)
            .margin(Sides {
                left: 96.0,
                right: 96.0,
                ..Sides::default()
            }),
        crate::row![cancel, empty().expand(true, false), confirm]
            .align(Align::Fill, Align::Center)
            .margin(Sides {
                left: 6.0,
                right: 6.0,
                ..Sides::default()
            }),
    ]
    .least(0.0, DIALOG_HEADER)
    .key("header");
    sheet(
        SHEET_RADIUS,
        crate::column![header, content.expand(true, true).key("content")]
            .least(width, 0.0)
            .most_across(width)
            .into(),
    )
    .role(Role::Dialog)
    .accessible_name(title)
    .modal()
}

/// An alert: `heading` over `body`, then `extra` if there is some, then
/// its `answers` side by side, each telling its message.
pub fn alert<M: Clone>(
    heading: impl Into<String>,
    body: impl Into<String>,
    extra: Option<View<M>>,
    answers: Vec<(String, Answer, M)>,
) -> View<M> {
    let (heading, body) = (heading.into(), body.into());
    let said = (heading.clone(), body.clone());
    let mut message: Vec<View<M>> = Vec::new();
    if !heading.is_empty() {
        message.push(
            label(heading)
                .font(TITLE_FONT)
                .wrap()
                .centred()
                .key("heading")
                .into(),
        );
    }
    if !body.is_empty() {
        message.push(label(body).wrap().centred().key("body").into());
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
    let answers = row(answers
        .into_iter()
        .enumerate()
        .map(|(at, (text, look, pressed))| {
            let button = crate::overlay![
                label(text)
                    .font(HEADING_FONT)
                    .ellipsize()
                    .align(Align::Center, Align::Center)
            ]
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
                Answer::Suggested => button.chosen(false),
                Answer::Destructive => button.destructive(false),
            };
            if at == 0 {
                button.take_focus("answer")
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
        ALERT_RADIUS,
        crate::column![message.key("message"), answers.key("answers")]
            .least(ALERT_WIDTH, 0.0)
            .most_across(ALERT_WIDTH)
            .into(),
    )
    .role(Role::AlertDialog)
    .accessible_name(said.0)
    .accessible_description(said.1)
    .modal()
}

/// A toast along the bottom of the window telling `text`, with a button
/// of `action`'s label telling its message when there is one, closed by
/// its button telling `dismissed`.
pub fn toast<M: Clone>(
    text: impl Into<String>,
    action: Option<(String, M)>,
    dismissed: M,
) -> View<M> {
    let close =
        crate::overlay![icon("window-close-symbolic", 16.0).align(Align::Center, Align::Center)]
            .accessible_name(gettext("Close"))
            .least(28.0, 28.0)
            .radius(14.0)
            .hovered_fill(Paint::Current(0.15))
            .pressed_fill(Paint::Current(0.3))
            .on_press(dismissed)
            .key("close");
    let action = action.map(|(text, pressed)| {
        crate::overlay![
            label(text)
                .font(HEADING_FONT)
                .align(Align::Center, Align::Center)
                .margin(Sides {
                    left: 10.0,
                    right: 10.0,
                    ..Sides::default()
                })
        ]
        .least(0.0, 28.0)
        .radius(14.0)
        .hovered_fill(Paint::Current(0.15))
        .pressed_fill(Paint::Current(0.3))
        .on_press(pressed)
        .key("action")
    });
    let toast = crate::overlay![
        crate::row![
            label(text)
                .wrap()
                .align(Align::Start, Align::Center)
                .expand(true, false)
                .margin(Sides {
                    left: 6.0,
                    right: 6.0,
                    ..Sides::default()
                }),
            ..action,
            close,
        ]
        .spacing(6.0)
        .margin(Sides {
            top: 6.0,
            right: 6.0,
            bottom: 6.0,
            left: 12.0,
        })
    ]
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
    });
    crate::overlay![toast]
        .radius(TOAST / 2.0)
        .box_shadow(BoxShadow {
            offset: Point { x: 0.0, y: 2.0 },
            blur: 6.0,
            spread: 2.0,
            color: [0.0, 0.0, 0.024, 0.03],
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

/// `color` as `#rrggbb`.
pub fn hex(color: u32) -> String {
    format!("#{:06x}", color & 0x00ff_ffff)
}

/// A color written `#rrggbb` or `rrggbb`.
pub fn parse_hex(text: &str) -> Option<u32> {
    let digits = text.trim().trim_start_matches('#');
    (digits.len() == 6)
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

/// `color`, `0xrrggbb`, as 0..1 RGBA.
pub fn color_of(color: u32) -> [f32; 4] {
    let [_, red, green, blue] = color.to_be_bytes();
    let channel = |value: u8| f32::from(value) / 255.0;
    [channel(red), channel(green), channel(blue), 1.0]
}

/// A dialog titled `title` offering the palette's colors and one typed,
/// `text` as typed so far; the one `chosen` ticked. A color pressed, or
/// one typed and entered, tells `picked`.
pub fn color_chooser<M: Clone + 'static>(
    title: impl Into<String>,
    chosen: Option<u32>,
    text: &str,
    edited: impl Fn(String) -> M + 'static,
    picked: impl Fn(u32) -> M,
    close: M,
) -> View<M> {
    let swatches = PALETTE.iter().enumerate().flat_map(|(column, shades)| {
        let picked = &picked;
        shades.iter().enumerate().map(move |(at, &color)| {
            let tick = (chosen == Some(color)).then(|| {
                let light = color_of(color)[..3].iter().sum::<f32>() > 2.0;
                icon("object-select-symbolic", 16.0)
                    .foreground(if light {
                        [0.0, 0.0, 0.0, 0.8]
                    } else {
                        [1.0, 1.0, 1.0, 1.0]
                    })
                    .align(Align::Center, Align::Center)
            });
            overlay(tick)
                .least(SWATCH, SWATCH)
                .radius(SWATCH / 2.0)
                .fill(color_of(color))
                .border(1.0, Paint::Current(0.15))
                .tooltip(hex(color))
                .on_press(picked(color))
                .role(Role::RadioButton)
                .toggled(chosen == Some(color))
                .cell(column, at, 1, 1)
                .key(color)
        })
    });
    let typed = parse_hex(text);
    let field = crate::overlay![
        entry(text)
            .placeholder("#rrggbb")
            .on_input(edited)
            .align(Align::Fill, Align::Center)
            .margin(Sides {
                left: 9.0,
                right: 9.0,
                ..Sides::default()
            })
    ]
    .least(0.0, 34.0)
    .radius(9.0)
    .fill(Paint::Current(0.1))
    .focus_within()
    .expand(true, false)
    .key("field");
    let preview = empty()
        .least(34.0, 34.0)
        .radius(9.0)
        .fill(typed.map_or([0.0; 4], color_of))
        .border(1.0, Paint::Current(0.15))
        .key("preview");
    let entered = typed.map(&picked);
    let custom = crate::row![preview, field]
        .spacing(6.0)
        .on_key(move |keystroke| {
            (keystroke.pressed && matches!(keystroke.keysym, Keysym::Return | Keysym::KP_Enter))
                .then(|| entered.clone())
                .flatten()
        });
    let content = crate::column![
        grid(swatches)
            .spacing(SWATCH_SPACING)
            .align(Align::Center, Align::Start)
            .key("palette"),
        custom.key("custom"),
    ]
    .spacing(18.0)
    .margin(Sides {
        top: 6.0,
        right: 18.0,
        bottom: 18.0,
        left: 18.0,
    });
    #[expect(clippy::cast_precision_loss, reason = "nine columns")]
    let columns = PALETTE.len() as f32;
    let width = columns * SWATCH + (columns - 1.0) * SWATCH_SPACING + 2.0 * 18.0;
    dialog(title, width, close, content)
}
