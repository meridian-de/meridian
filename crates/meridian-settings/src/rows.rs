//! Rows that show a setting and write it back.

use meridian_i18n::tr;
use std::rc::Rc;

use meridian_config::groups;
use meridian_desktop::{DesktopEntry, Icon};
use meridian_toolkit::{
    Align, Insets, IntoView, Steps, View, Widget, WidgetAccess, WidgetInput, WidgetLayout,
    WidgetLook, column, entry, entry_row, icon_button, label, overlay, row, section, spin_button,
};

use crate::{
    config,
    window::{Message, Ui},
};

/// A section of `rows` on a card list, under its `title` and `description`
/// where they are not empty.
pub fn group(
    title: impl Into<String>,
    description: impl Into<String>,
    rows: impl IntoIterator<Item = impl IntoView<Message>>,
) -> View<Message> {
    section(title).description(description).rows(rows).into()
}

/// A row holding a button with `title`, lined up with the titles of the
/// rows around it.
pub fn button_row(title: String, pressed: Message) -> View<Message> {
    overlay![
        meridian_toolkit::button(title)
            .on_press(pressed)
            .align(Align::Start, Align::Center)
    ]
    .min_size(0.0, meridian_toolkit::row_height())
    .margin(Insets {
        left: 14.0,
        right: 14.0,
        ..Insets::default()
    })
    .into()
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
    .min_size(0.0, meridian_toolkit::row_height())
    .into()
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

/// The session clock format read from `panel.clock_format`.
pub fn clock_format() -> meridian_time::Clock {
    match config::get::<groups::Panel>().clock_format {
        groups::HourFormat::TwelveHour => meridian_time::Clock::TwelveHour,
        groups::HourFormat::TwentyFourHour => meridian_time::Clock::TwentyFourHour,
    }
}

/// Formats `minutes` after midnight according to `panel.clock_format`.
pub fn format_time(minutes: u32) -> String {
    format_time_with(minutes, clock_format())
}

fn format_time_with(minutes: u32, format: meridian_time::Clock) -> String {
    let clamped = minutes.min(23 * 60 + 59);
    let at = meridian_time::civil::time((clamped / 60) as i8, (clamped % 60) as i8, 0, 0);
    meridian_time::time(at, format, false)
}

/// Formats a whole hour (`0..=23`) according to `panel.clock_format`.
pub fn format_hour(hour: u32) -> String {
    format_hour_with(hour, clock_format())
}

fn format_hour_with(hour: u32, format: meridian_time::Clock) -> String {
    let hour = hour % 24;
    match format {
        meridian_time::Clock::TwentyFourHour => format!("{hour:02}"),
        meridian_time::Clock::TwelveHour => {
            format!("{} {}", twelve_hour(hour), period_label(hour >= 12))
        }
    }
}

/// Active schedule summary subtitle, or empty when disabled.
pub fn schedule_subtitle(scheduled: bool, from: u32, until: u32) -> String {
    if scheduled {
        tr!(
            "from-from-until-until",
            from = &format_time(from),
            until = &format_time(until)
        )
    } else {
        String::new()
    }
}

fn twelve_hour(hour: u32) -> u32 {
    match hour % 12 {
        0 => 12,
        other => other,
    }
}

fn hour_from_twelve(shown: u32, pm: bool) -> u32 {
    (shown % 12) + if pm { 12 } else { 0 }
}

fn period_label(pm: bool) -> String {
    if pm { tr!("pm") } else { tr!("am") }
}

/// `minutes` after midnight as wrapping spin controls honoring `panel.clock_format`.
pub fn clock(minutes: u32, set: impl Fn(u32) -> Message + Clone + 'static) -> View<Message> {
    clock_with_step(minutes, 5.0, 4.0, set)
}

fn hour_spin(
    hour: u32,
    minute: u32,
    twelve: bool,
    set: impl Fn(u32) -> Message + Clone + 'static,
) -> View<Message> {
    let pm = hour >= 12;
    let spin = if twelve {
        let shown = twelve_hour(hour);
        spin_button(
            f64::from(shown),
            Steps::new(1.0, 12.0, 1.0).wrapping(),
            move |value| set(hour_from_twelve(value.round() as u32, pm) * 60 + minute),
        )
        .shown_as(format!("{shown}"))
    } else {
        spin_button(
            f64::from(hour),
            Steps::new(0.0, 23.0, 1.0).wrapping(),
            move |value| set((value.round() as u32 % 24) * 60 + minute),
        )
        .shown_as(format!("{hour:02}"))
    };
    spin.accessible_name(tr!("hour")).key("hour").into()
}

/// `minutes` after midnight with an explicit minute step and control spacing.
pub fn clock_with_step(
    minutes: u32,
    minute_step: f64,
    spacing: f32,
    set: impl Fn(u32) -> Message + Clone + 'static,
) -> View<Message> {
    let (hour, minute) = ((minutes / 60) % 24, minutes % 60);
    let twelve = clock_format() == meridian_time::Clock::TwelveHour;
    let set_minute = set.clone();
    let minute_spin = spin_button(
        f64::from(minute),
        Steps::new(0.0, 59.0, minute_step).wrapping(),
        move |value| set_minute(hour * 60 + (value.round() as u32 % 60)),
    )
    .shown_as(format!("{minute:02}"))
    .accessible_name(tr!("minute"))
    .key("minute");
    let mut parts: Vec<View<Message>> = vec![
        hour_spin(hour, minute, twelve, set.clone()),
        label(":").align(Align::Center, Align::Center).into(),
        minute_spin.into(),
    ];
    if twelve {
        parts.push(
            meridian_toolkit::button(period_label(hour >= 12))
                .on_press(set(((hour + 12) % 24) * 60 + minute))
                .align(Align::Center, Align::Center)
                .key("period")
                .into(),
        );
    }
    row(parts)
        .spacing(spacing)
        .align(Align::Center, Align::Center)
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

    #[test]
    fn twelve_hour_conversion_round_trips_every_hour() {
        for hour in 0..24 {
            let shown = twelve_hour(hour);
            assert!((1..=12).contains(&shown), "hour {hour} -> {shown}");
            assert_eq!(hour_from_twelve(shown, hour >= 12), hour);
        }
        assert_eq!(
            format_hour_with(0, meridian_time::Clock::TwelveHour),
            "12 AM"
        );
        assert_eq!(
            format_hour_with(12, meridian_time::Clock::TwelveHour),
            "12 PM"
        );
        assert_eq!(
            format_hour_with(21, meridian_time::Clock::TwelveHour),
            "9 PM"
        );
        assert_eq!(
            format_hour_with(7, meridian_time::Clock::TwentyFourHour),
            "07"
        );
        assert_eq!(
            format_time_with(21 * 60 + 5, meridian_time::Clock::TwentyFourHour),
            "21:05"
        );
        let twelve = format_time_with(21 * 60 + 5, meridian_time::Clock::TwelveHour);
        assert!(twelve.contains("9:05") && twelve.contains("PM"), "{twelve}");
    }
}
