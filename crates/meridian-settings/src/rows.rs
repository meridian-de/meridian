//! Rows that show a setting and write it back.

use meridian_i18n::tr;
use std::rc::Rc;

use meridian_desktop::{DesktopEntry, Icon};
use meridian_toolkit::{
    Align, Insets, IntoView, Paint, Steps, View, Widget, WidgetInput, WidgetLayout, WidgetLook,
    WidgetMaterial, column, entry, entry_row, icon, icon_button, label, overlay, paint, row,
    section, spin_button,
};

use crate::window::{Message, Ui};

/// A section of `rows` on a card list, under its `title` and `description`
/// where they are not empty.
pub fn group(
    title: impl Into<String>,
    description: impl Into<String>,
    rows: impl IntoIterator<Item = impl IntoView<Message>>,
) -> View<Message> {
    section(title).description(description).rows(rows).into()
}

const BUTTON_ROW: f32 = 50.0;

/// A row that is a button: its icon, if it has one, and `title` in its
/// middle.
pub fn button_row(icon_name: Option<&str>, title: String, pressed: Message) -> View<Message> {
    let icon = icon_name.map(|name| icon(name, 16.0).align(Align::Center, Align::Center));
    let title = label(title)
        .font(meridian_toolkit::Font::HEADING)
        .align(Align::Center, Align::Center);
    overlay![
        row![..icon, title]
            .spacing(6.0)
            .align(Align::Center, Align::Center)
            .margin(Insets {
                left: 14.0,
                right: 14.0,
                ..Insets::default()
            })
    ]
    .min_size(0.0, BUTTON_ROW)
    .hover_background(paint::LIST_ROW_HOVER)
    .pressed_background(paint::LIST_ROW_PRESSED)
    .on_press(pressed)
}

/// Between the controls at the end of a row.
pub const SUFFIX_SPACING: f32 = 6.0;

/// A row whose field shows `text` and is edited as a draft by `id`, which
/// is applied, telling `applied` with it, as Enter or the button after it
/// is pressed.
pub fn text_row(
    ui: &Ui,
    id: &str,
    title: impl Into<String>,
    text: &str,
    applied: impl Fn(String) -> Message,
) -> View<Message> {
    let draft = ui.draft(id);
    let shown = draft.unwrap_or(text).to_owned();
    let applied = Message::Both(Rc::from([
        applied(shown.clone()),
        Message::Undraft(id.to_owned()),
    ]));
    let (edited, focused, started) = (id.to_owned(), id.to_owned(), text.to_owned());
    let drafting = draft.is_some();
    let field = entry(&shown)
        .on_input(move |text| Message::Draft(edited.clone(), text))
        .on_focus(move |focus| {
            let editing = Message::Editing(focused.clone(), focus);
            if focus && !drafting {
                Message::Both(Rc::from([
                    Message::Draft(focused.clone(), started.clone()),
                    editing,
                ]))
            } else {
                editing
            }
        })
        .on_submit(applied.clone())
        .align(Align::Fill, Align::Center);
    let apply =
        (shown != text).then(|| row_button("object-select-symbolic", &tr!("apply"), applied));
    entry_row(title, field)
        .suffixes(apply)
        .key(id.to_owned())
        .into()
}

/// A row showing a property: its `title` small and dim over its `value`.
pub fn property_row(title: String, value: String) -> View<Message> {
    overlay![
        column![
            label(title)
                .font(meridian_toolkit::Font::SMALL)
                .opacity(meridian_toolkit::style::DIM)
                .align(Align::Start, Align::Center),
            label(value).wrap().align(Align::Start, Align::Center),
        ]
        .spacing(2.0)
        .margin(Insets {
            top: 8.0,
            right: 14.0,
            bottom: 8.0,
            left: 14.0,
        })
    ]
    .min_size(0.0, 50.0)
}

const PILL: f32 = 42.0;
const PILL_SIDES: f32 = 32.0;

/// What a pill button does to look like.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pill {
    Plain,
    /// Filled in the accent.
    Suggested,
    /// Red, for what cannot be undone.
    Destructive,
}

/// A rounded button with `text`.
pub fn pill(text: String, kind: Pill) -> View<Message> {
    let button = overlay![
        label(text)
            .font(meridian_toolkit::Font::HEADING)
            .align(Align::Center, Align::Center)
            .margin(Insets {
                left: PILL_SIDES,
                right: PILL_SIDES,
                ..Insets::default()
            })
    ]
    .min_size(0.0, PILL)
    .radius(PILL / 2.0);
    match kind {
        Pill::Plain => button
            .background(Paint::Foreground(0.1))
            .hover_background(Paint::Foreground(0.15))
            .pressed_background(Paint::Foreground(0.3)),
        Pill::Suggested => button.chosen(false),
        Pill::Destructive => button.destructive(false),
    }
}

/// A flat round button with an icon, at the end of a row, `tooltip` saying
/// what pressing it does.
pub fn row_button(icon: &str, tooltip: &str, pressed: Message) -> View<Message> {
    icon_button(icon, tooltip)
        .flat()
        .on_press(pressed)
        .key(icon.to_owned())
        .into()
}

/// `minutes` after midnight as an hour and a minute each in a spin button
/// going round, shown as a clock shows them: 07:05; telling what `set`
/// makes of the minutes they are changed to.
pub fn clock(minutes: u32, set: impl Fn(u32) -> Message + Clone + 'static) -> View<Message> {
    let (hour, minute) = (minutes / 60, minutes % 60);
    let part = |part: &'static str, value: u32, steps: Steps, changed: fn(u32, u32) -> u32| {
        let set = set.clone();
        spin_button(f64::from(value), steps, move |value| {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "an hour or a minute within its steps"
            )]
            let value = value.round() as u32;
            set(changed(value, minutes))
        })
        .shown_as(format!("{value:02}"))
        .key(part)
    };
    row![
        part(
            "hour",
            hour,
            Steps::new(0.0, 23.0, 1.0).wrapping(),
            |hour, minutes| hour * 60 + minutes % 60,
        ),
        label(":").align(Align::Center, Align::Center),
        part(
            "minute",
            minute,
            Steps::new(0.0, 59.0, 5.0).wrapping(),
            |minute, minutes| minutes / 60 * 60 + minute,
        ),
    ]
    .spacing(4.0)
    .into()
}

/// The name and icon of the app listed by `id`: from its entry while it is
/// installed, which keeps them, and as kept once it is removed.
pub fn app_name_and_icon(id: &str, entry: Option<&DesktopEntry>) -> (Option<String>, Option<Icon>) {
    if let Some(entry) = entry {
        meridian_apps::keep(id, entry);
        return (Some(entry.name()), entry.icon());
    }
    let Some(kept) = meridian_apps::kept(id) else {
        return (None, None);
    };
    (Some(kept.name), kept.icon.map(Icon::File))
}

/// "5 minutes", "1 hour", "45 seconds".
pub fn describe_seconds(value: u32) -> String {
    if value.is_multiple_of(3600) {
        let hours = value / 3600;
        tr!("hours-hour", hours = hours)
    } else if value.is_multiple_of(60) {
        let minutes = value / 60;
        tr!("minutes-minute", minutes = minutes)
    } else {
        tr!("seconds-second", seconds = value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_read_in_the_largest_whole_unit() {
        assert_eq!(describe_seconds(420), "7 minutes");
        assert_eq!(describe_seconds(3600), "1 hour");
        assert_eq!(describe_seconds(45), "45 seconds");
    }
}
