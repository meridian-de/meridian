//! How the keys and the toolbar's buttons look: keys set into the plate with
//! the controls' fills, their function's label or icon on them, and round
//! buttons along the top.

use meridian_toolkit::{
    Align, Font, Insets, Phase, View, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, empty,
    icon, label, overlay, paint,
    style::{Style, alpha},
    surface::WidgetMaterial,
};

use super::{Keys, Latch, Message, Shift};
use crate::layout::{Action, Key, Page};

/// Around each key, between it and the next.
pub const KEY_MARGIN: f32 = 3.0;
pub const KEY_RADIUS: f32 = 8.0;
/// Of the plate and the cards over it.
pub const CARD_RADIUS: f32 = 16.0;
/// The toolbar's buttons: their least width, their corners and the room
/// between them.
pub const TOOL_WIDTH: f32 = 40.0;
const TOOL_RADIUS: f32 = 16.0;
pub const TOOL_SPACING: f32 = 4.0;
const ICON: f32 = 16.0;

/// The interface's font, `pixels` tall.
pub const fn font(pixels: f32) -> Font {
    Font::BODY.pixel_size(pixels)
}

impl Keys {
    pub(super) fn key_view(
        &self,
        style: &Style,
        key: &Key,
        layout_name: &str,
        upper: bool,
        down: &[Action],
        pressed: bool,
    ) -> View<Message> {
        let mut on = false;
        let mut locked = false;
        let face = match &key.action {
            Action::Text { plain, shifted } => label(if upper { shifted } else { plain }.clone())
                .font(font(20.0))
                .into(),
            Action::Shift => {
                on = upper;
                function(if self.shift == Shift::Locked {
                    "⇪"
                } else {
                    "⇧"
                })
            }
            Action::Modifier(modifier) => {
                let latch = self.modifiers.get(modifier);
                on = latch.is_some() || down.contains(&key.action);
                locked = latch == Some(&Latch::Locked);
                function(modifier.label())
            }
            action => face(action, layout_name),
        };
        let mut layers = vec![face.align(Align::Center, Align::Center)];
        if let (Some(digit), Action::Text { .. }) = (key.digit, &key.action) {
            layers.push(
                label(digit)
                    .font(font(11.0))
                    .opacity(0.55)
                    .margin(Insets {
                        top: 2.0,
                        right: 5.0,
                        bottom: 2.0,
                        left: 5.0,
                    })
                    .align(Align::End, Align::Start)
                    .into(),
            );
        }
        // A modifier tapped twice, on until tapped again.
        if locked {
            layers.push(
                empty()
                    .margin(Insets::all(3.0))
                    .radius(KEY_RADIUS - 3.0)
                    .border(2.0, alpha(style.accent.foreground, 0.85)),
            );
        }
        let key = overlay(layers)
            .margin(Insets::all(KEY_MARGIN))
            .radius(KEY_RADIUS)
            .held_control(true, pressed);
        if on {
            key.chosen(true).into()
        } else {
            key.into()
        }
    }
}

/// A key off the grid, as the emoji page's, that takes presses itself:
/// Backspace deleting as it is held, the others doing what they do as they
/// are let go of.
pub fn working_key(key: &Key, layout_name: &str) -> View<Message> {
    let key_view = overlay![face(&key.action, layout_name).align(Align::Center, Align::Center)]
        .margin(Insets::all(KEY_MARGIN))
        .radius(KEY_RADIUS)
        .control(true);
    if key.action == Action::Backspace {
        key_view
            .on_touch(|touch| match touch.phase {
                Phase::Down => Some(Message::Delete(true)),
                Phase::Up | Phase::Canceled => Some(Message::Delete(false)),
                Phase::Moved => None,
            })
            .into()
    } else {
        key_view.on_press(Message::Act(key.action.clone())).into()
    }
}

fn face(action: &Action, layout_name: &str) -> View<Message> {
    match action {
        Action::Text { plain, .. } => label(plain.clone()).font(font(20.0)).into(),
        Action::Shift => function("⇧"),
        Action::Backspace => icon("edit-clear-symbolic", ICON).into(),
        Action::Enter => function("⏎"),
        Action::Space => function(layout_name),
        Action::Page(Page::Letters) => function("ABC"),
        Action::Page(Page::Numbers) => function("?123"),
        Action::Page(Page::Symbols) => function("=\\<"),
        Action::Page(Page::Controls) => icon("view-more-horizontal-symbolic", ICON).into(),
        Action::NextLayout => icon("preferences-desktop-locale-symbolic", ICON).into(),
        Action::Control(control) => function(control.label()),
        Action::Modifier(modifier) => function(modifier.label()),
    }
}

fn function(text: &str) -> View<Message> {
    label(text).font(font(15.0)).into()
}

/// A round button of the toolbar showing `name`, its tooltip what it
/// does as `said`, telling `message`, in the accent while it is `on`.
pub fn tool(name: &str, said: String, message: Message, on: bool) -> View<Message> {
    let button = overlay![icon(name, ICON).align(Align::Center, Align::Center)]
        .min_size(TOOL_WIDTH, 32.0)
        .radius(TOOL_RADIUS)
        .flat_control()
        .tooltip(said)
        .on_press(message);
    if on {
        button.foreground(paint::ACCENT_TEXT).into()
    } else {
        button.into()
    }
}

/// A button of the toolbar saying what it does; the one `suggested` in the
/// accent.
/// A word on the strip, the one typed in bold, tapped for `picked` and held
/// for `kept`.
pub fn strip_word(word: &str, typed: bool, picked: Message, kept: Message) -> View<Message> {
    let font = if typed { font(16.0).bold() } else { font(16.0) };
    overlay![
        label(word)
            .font(font)
            .ellipsize()
            .align(Align::Center, Align::Center)
    ]
    .min_size(0.0, 32.0)
    .expand_width()
    .radius(TOOL_RADIUS)
    .flat_control()
    .on_press(picked)
    .on_long_press(kept)
    .into()
}

pub fn worded(text: &str, message: Message, suggested: bool) -> View<Message> {
    let button = overlay![
        label(text)
            .margin(Insets {
                top: 0.0,
                right: 14.0,
                bottom: 0.0,
                left: 14.0,
            })
            .align(Align::Center, Align::Center)
    ]
    .min_size(TOOL_WIDTH, 32.0)
    .radius(TOOL_RADIUS)
    .on_press(message);
    if suggested {
        button.chosen(true).into()
    } else {
        button.flat_control().into()
    }
}
