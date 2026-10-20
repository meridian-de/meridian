//! The tool's bars: the one to choose the kind of shot with, and the one
//! to paint with.

use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Paint, Sides, View, empty, entry, icon, label, overlay, row,
    style::{Style, Tier},
};

use super::{
    marks::{self, Brush, Size},
    tool::{Message, Mode, Tool},
};
use crate::screenshot::Keep;

pub(super) const BAR_SHADOW: i32 = 12;
const BUTTON: f32 = 32.0;
const PADDING: f32 = 6.0;
const HEIGHT: f32 = BUTTON + 2.0 * PADDING;
const TOOL_SPACING: f32 = 6.0;
const PAINT_SPACING: f32 = 2.0;
const LABEL_SIDES: f32 = 14.0;
const SYMBOL: f32 = 16.0;
const SEPARATOR_SIDES: f32 = 4.0;
const SWATCH: f32 = 16.0;
#[expect(clippy::cast_possible_truncation, reason = "a few pixels")]
pub(super) const TOOL_BAR_HEIGHT: i32 = (BUTTON + 2.0 * PADDING) as i32 + BAR_SHADOW;
/// How big the paint bar is, without its shadow's room: its brushes,
/// colors, sizes, undo and redo, copy and save, and the lines between
/// them.
#[expect(clippy::cast_possible_truncation, reason = "a few pixels")]
pub(super) const PAINT_BAR_SIZE: (i32, i32) = {
    let buttons = (Brush::ALL.len() + marks::COLORS.len() + Size::ALL.len() + 4) as f32;
    let separators = 4.0;
    let gaps = buttons + separators - 1.0;
    (
        (2.0 * PADDING
            + buttons * BUTTON
            + separators * (1.0 + 2.0 * SEPARATOR_SIDES)
            + gaps * PAINT_SPACING) as i32,
        (BUTTON + 2.0 * PADDING) as i32,
    )
};

fn bar(style: &Style, buttons: Vec<View<Message>>, spacing: f32) -> View<Message> {
    #[expect(clippy::cast_precision_loss, reason = "a few pixels")]
    let shadow = BAR_SHADOW as f32;
    overlay([row(buttons).spacing(spacing).margin(Sides::all(PADDING))])
        .radius(HEIGHT / 2.0)
        .part(style, Tier::Bar)
        .align(Align::Center, Align::Start)
        .margin(Sides {
            top: 0.0,
            right: shadow,
            bottom: shadow,
            left: shadow,
        })
}

fn button(
    style: &Style,
    content: View<Message>,
    sides: f32,
    checked: bool,
    pressed: Message,
) -> View<Message> {
    overlay([content
        .margin(Sides {
            top: 0.0,
            right: sides,
            bottom: 0.0,
            left: sides,
        })
        .align(Align::Center, Align::Center)])
    .least(BUTTON, BUTTON)
    .radius(BUTTON / 2.0)
    .bar_control(style, true, checked)
    .focusable(false)
    .on_press(pressed)
}

fn symbol_button(
    style: &Style,
    name: &str,
    tooltip: String,
    checked: bool,
    pressed: Message,
) -> View<Message> {
    button(style, icon(name, SYMBOL), 0.0, checked, pressed).tooltip(tooltip)
}

fn separator(sides: f32) -> View<Message> {
    empty()
        .least(1.0, 0.0)
        .fill(Paint::Current(0.15))
        .margin(Sides {
            top: 6.0,
            right: sides,
            bottom: 6.0,
            left: sides,
        })
}

pub(super) fn tool_bar(style: &Style, tool: &Tool) -> View<Message> {
    let video = tool.video;
    let mut buttons = vec![
        symbol_button(
            style,
            "camera-photo-symbolic",
            gettext("Screenshot"),
            !video,
            Message::Video(false),
        ),
        symbol_button(
            style,
            "camera-video-symbolic",
            gettext("Screen Recording"),
            video,
            Message::Video(true),
        ),
        separator(0.0),
    ];
    for mode in Mode::ALL {
        let name = match mode {
            Mode::Selection => gettext("Selection"),
            Mode::Window => gettext("Window"),
            Mode::Screen => gettext("Screen"),
        };
        buttons.push(button(
            style,
            label(name),
            LABEL_SIDES,
            tool.mode == mode,
            Message::Mode(mode),
        ));
    }
    if video {
        buttons.push(symbol_button(
            style,
            "audio-speakers-symbolic",
            gettext("Record System Sound"),
            tool.system_sound,
            Message::SystemSound,
        ));
        buttons.push(symbol_button(
            style,
            "audio-input-microphone-symbolic",
            gettext("Record the Microphone"),
            tool.microphone,
            Message::Microphone,
        ));
    } else {
        buttons.push(symbol_button(
            style,
            "input-mouse-symbolic",
            gettext("Show Pointer"),
            tool.pointer,
            Message::ShowPointer,
        ));
    }
    let (name, tooltip) = if video {
        ("media-record-symbolic", gettext("Start Recording"))
    } else {
        ("camera-photo-symbolic", gettext("Take Screenshot"))
    };
    // The colors of the bar's, the other way round.
    let ready = tool.capturable();
    let (background, foreground) = (style.card.foreground, style.card.background);
    buttons.push(
        overlay([icon(name, SYMBOL).align(Align::Center, Align::Center)])
            .least(BUTTON, BUTTON)
            .radius(BUTTON / 2.0)
            .fill(if ready {
                background
            } else {
                [
                    background[0],
                    background[1],
                    background[2],
                    background[3] * 0.3,
                ]
            })
            .foreground(foreground)
            .focusable(false)
            .sensitive(ready)
            .tooltip(tooltip)
            .on_press(Message::Take(Keep::Both)),
    );
    buttons.push(symbol_button(
        style,
        "window-close-symbolic",
        gettext("Close"),
        false,
        Message::Close,
    ));
    bar(style, buttons, TOOL_SPACING)
}

pub(super) fn paint_bar(style: &Style, tool: &Tool) -> View<Message> {
    let foreground = style.card.foreground;
    let mut buttons: Vec<View<Message>> = Brush::ALL
        .into_iter()
        .map(|brush| {
            let (name, key) = match brush {
                Brush::Pen => (gettext("Pen"), "P"),
                Brush::Highlighter => (gettext("Highlighter"), "H"),
                Brush::Arrow => (gettext("Arrow"), "A"),
                Brush::Box => (gettext("Box"), "B"),
                Brush::Text => (gettext("Text"), "T"),
                Brush::Redact => (gettext("Hide"), "R"),
                Brush::Step => (gettext("Numbered Step"), "N"),
            };
            button(
                style,
                marks::icon(brush, foreground),
                0.0,
                tool.brush == Some(brush),
                Message::Brush(brush),
            )
            .tooltip(format!("{name} ({key})"))
        })
        .collect();
    buttons.push(separator(SEPARATOR_SIDES));
    for (index, (name, color)) in marks::COLORS.into_iter().enumerate() {
        let swatch = empty()
            .least(SWATCH, SWATCH)
            .radius(SWATCH / 2.0)
            .fill(color)
            .border(1.0, [foreground[0], foreground[1], foreground[2], 0.3]);
        buttons.push(
            button(
                style,
                swatch,
                0.0,
                tool.color == index,
                Message::Color(index),
            )
            .tooltip(gettext(name)),
        );
    }
    buttons.push(separator(SEPARATOR_SIDES));
    for size in Size::ALL {
        let name = match size {
            Size::Small => gettext("Thin"),
            Size::Medium => gettext("Medium"),
            Size::Large => gettext("Thick"),
        };
        let dot = empty()
            .least(size.dot(), size.dot())
            .radius(size.dot() / 2.0)
            .fill(Paint::Current(1.0));
        buttons.push(button(style, dot, 0.0, tool.size == size, Message::Size(size)).tooltip(name));
    }
    buttons.push(separator(SEPARATOR_SIDES));
    let ready = tool.capturable();
    let action = |name: &str, tooltip: String, sensitive: bool, pressed: Message| {
        let shown = button(style, icon(name, SYMBOL), 0.0, false, pressed)
            .tooltip(tooltip)
            .sensitive(sensitive);
        if sensitive { shown } else { shown.opacity(0.4) }
    };
    buttons.extend([
        action(
            "edit-undo-symbolic",
            gettext("Undo (Ctrl+Z)"),
            tool.undoable(),
            Message::Undo,
        ),
        action(
            "edit-redo-symbolic",
            gettext("Redo (Ctrl+Shift+Z)"),
            tool.redoable(),
            Message::Redo,
        ),
        separator(SEPARATOR_SIDES),
        action(
            "edit-copy-symbolic",
            gettext("Copy (Ctrl+C)"),
            ready,
            Message::Take(Keep::Copy),
        ),
        action(
            "document-save-symbolic",
            gettext("Save (Ctrl+S)"),
            ready,
            Message::Take(Keep::Save),
        ),
    ]);
    bar(style, buttons, PAINT_SPACING).align(Align::Start, Align::Start)
}

pub(super) fn text_field(text: &str) -> View<Message> {
    overlay([entry(text)
        .placeholder(gettext("Text"))
        .on_input(Message::Typed)
        .on_submit(Message::Write)
        .take_focus(0)
        .least(180.0, 0.0)])
    .margin(Sides::all(PADDING))
}
