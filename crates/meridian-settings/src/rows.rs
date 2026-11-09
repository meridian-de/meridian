//! Rows that show a setting and write it back.

use std::rc::Rc;

use gio::prelude::*;
use glib::Variant;
use meridian_i18n::{gettext, ngettext_f};
use meridian_toolkit::{
    Align, Paint, Sender, Sides, Steps, View, action_row, boxed_list, column, combo_row, entry,
    entry_row, icon, label, overlay, preferences_group, row, slider, spin_button, spin_row,
    style::Style, switch_row,
};

use crate::window::{Message, Ui};

/// None when the schema is not installed, where making it would abort;
/// otherwise the settings, the window drawn again as they change.
pub fn installed_settings(sender: &Sender<Message>, schema: &str) -> Option<gio::Settings> {
    let installed = gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(schema, true))
        .is_some();
    if !installed {
        tracing::warn!("settings schema {schema} is not installed");
        return None;
    }
    let settings = gio::Settings::new(schema);
    let sender = sender.clone();
    settings.connect_changed(None, move |_, _| sender.send(Message::Refresh));
    Some(settings)
}

pub fn write(settings: &gio::Settings, key: &str, value: &Variant) {
    if let Err(error) = settings.set_value(key, value) {
        tracing::warn!("cannot set {key}: {error}");
    }
}

/// A switch row showing the boolean `key`, flipping it as it is pressed.
pub fn switch(
    style: &Style,
    settings: &gio::Settings,
    key: &'static str,
    title: impl Into<String>,
    subtitle: impl Into<String>,
) -> View<Message> {
    let on = meridian_device::value(settings, key)
        .get::<bool>()
        .unwrap_or_default();
    switch_row(
        style,
        title,
        subtitle,
        on,
        Message::Write(settings.clone(), key, (!on).to_variant()),
    )
    .key(key)
}

/// A switch row for a key with more values than on and off: `off` is one
/// of them, anything else shows as on, and turning it on writes `on`.
pub fn switch_between(
    style: &Style,
    settings: &gio::Settings,
    key: &'static str,
    (on, off): (Variant, Variant),
    title: impl Into<String>,
    subtitle: impl Into<String>,
) -> View<Message> {
    let shown_on = meridian_device::value(settings, key) != off;
    switch_row(
        style,
        title,
        subtitle,
        shown_on,
        Message::Write(settings.clone(), key, if shown_on { off } else { on }),
    )
    .key(key)
}

/// A group of `rows` in a boxed list, under its `title` and `description`
/// where they are not empty.
pub fn group(
    style: &Style,
    title: impl Into<String>,
    description: impl Into<String>,
    rows: impl IntoIterator<Item = View<Message>>,
) -> View<Message> {
    preferences_group(
        title,
        description,
        None,
        [boxed_list(style, false, None, rows)],
    )
}

/// A spin row over the number `key` holds, kept within `steps`.
pub fn spin(
    ui: &Ui,
    style: &Style,
    settings: &gio::Settings,
    key: &'static str,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    steps: Steps,
) -> View<Message> {
    let stored = meridian_device::value(settings, key);
    let value = number(&stored);
    let text = ui
        .draft(key)
        .map_or_else(|| format_number(value), str::to_owned);
    let written = settings.clone();
    spin_row(
        style,
        title,
        subtitle,
        &text,
        value,
        steps,
        move |text| Message::Draft(key.to_owned(), text),
        move |value| Message::Write(written.clone(), key, number_like(&stored, value)),
    )
    .key(key)
}

fn number(value: &Variant) -> f64 {
    value
        .get::<u32>()
        .map(f64::from)
        .or_else(|| value.get::<i32>().map(f64::from))
        .or_else(|| value.get::<f64>())
        .unwrap_or_default()
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "whole numbers within a spin row's steps"
)]
fn number_like(like: &Variant, value: f64) -> Variant {
    if like.get::<u32>().is_some() {
        (value.round().max(0.0) as u32).to_variant()
    } else if like.get::<i32>().is_some() {
        (value.round() as i32).to_variant()
    } else {
        value.to_variant()
    }
}

fn format_number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value}")
    }
}

const SCALE: f32 = 200.0;

/// A row with its `title` and a slider over the number `key` holds, from
/// `lower` to `upper`.
pub fn scale(
    ui: &Ui,
    style: &Style,
    settings: &gio::Settings,
    key: &'static str,
    title: impl Into<String>,
    (lower, upper): (f64, f64),
) -> View<Message> {
    let stored = meridian_device::value(settings, key);
    let value = number(&stored);
    #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
    let share = ((value - lower) / (upper - lower)) as f32;
    let written = settings.clone();
    action_row(
        style,
        title,
        "",
        [],
        [slider(style, share, ui.is_held(key), move |share, held| {
            let value = lower + f64::from(share) * (upper - lower);
            Message::Slide(written.clone(), key, number_like(&stored, value), held)
        })
        .least(SCALE, 0.0)],
        None,
    )
    .key(key)
}

/// One of a few values of a key, each with its label.
pub struct Choice {
    pub value: Variant,
    pub label: String,
}

impl Choice {
    pub fn new(value: impl ToVariant, label: impl Into<String>) -> Self {
        Self {
            value: value.to_variant(),
            label: label.into(),
        }
    }
}

/// A combo row over a key that takes one of `choices`. A value set
/// elsewhere that is not among them shows as `describe` labels it, or as
/// it is written for none, since the row always shows one.
#[expect(clippy::too_many_arguments, reason = "what the row shows and binds")]
pub fn choices(
    ui: &Ui,
    style: &Style,
    settings: &gio::Settings,
    key: &'static str,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    choices: Vec<Choice>,
    describe: Option<fn(&Variant) -> String>,
) -> View<Message> {
    let stored = meridian_device::value(settings, key);
    let mut values: Vec<Variant> = choices.iter().map(|choice| choice.value.clone()).collect();
    let mut labels: Vec<String> = choices.into_iter().map(|choice| choice.label).collect();
    let chosen = values
        .iter()
        .position(|value| *value == stored)
        .unwrap_or_else(|| {
            labels.push(describe.map_or_else(|| stored.to_string(), |describe| describe(&stored)));
            values.push(stored);
            values.len() - 1
        });
    let values = Rc::new(values);
    let written = settings.clone();
    combo_row(
        style,
        title,
        subtitle,
        &labels,
        chosen,
        ui.is_open(key),
        Message::Open(key.into()),
        move |at| Message::Write(written.clone(), key, values[at].clone()),
        Message::Dismiss,
    )
    .key(key)
}

const BUTTON_ROW: f32 = 50.0;

/// A row that is a button: its icon, if it has one, and `title` in its
/// middle.
pub fn button_row(
    style: &Style,
    icon_name: Option<&str>,
    title: String,
    pressed: Message,
) -> View<Message> {
    let shades = style.list_row();
    let icon = icon_name.map(|name| icon(name, 16.0).align(Align::Center, Align::Center));
    let title = label(title)
        .font(meridian_toolkit::HEADING_FONT)
        .align(Align::Center, Align::Center);
    overlay([row(icon.into_iter().chain([title]))
        .spacing(6.0)
        .align(Align::Center, Align::Center)
        .margin(Sides {
            left: 14.0,
            right: 14.0,
            ..Sides::default()
        })])
    .least(0.0, BUTTON_ROW)
    .hovered_fill(Paint::Current(shades.hover))
    .pressed_fill(Paint::Current(shades.pressed))
    .on_press(pressed)
}

/// Between the controls at the end of a row.
pub const SUFFIX_SPACING: f32 = 6.0;

/// A row whose field shows `text` and is edited as a draft by `id`, which
/// is applied, telling `applied` with it, as Enter or the button after it
/// is pressed.
pub fn text_row(
    ui: &Ui,
    style: &Style,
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
        (shown != text).then(|| row_button("object-select-symbolic", &gettext("Apply"), applied));
    entry_row(style, title, ui.editing(id), shown.is_empty(), field, apply).key(id.to_owned())
}

/// A row showing a property: its `title` small and dim over its `value`.
pub fn property_row(title: String, value: String) -> View<Message> {
    overlay([column([
        label(title)
            .font(meridian_toolkit::SMALL_FONT)
            .opacity(meridian_toolkit::style::DIM)
            .align(Align::Start, Align::Center),
        label(value).wrap().align(Align::Start, Align::Center),
    ])
    .spacing(2.0)
    .margin(Sides {
        top: 8.0,
        right: 14.0,
        bottom: 8.0,
        left: 14.0,
    })])
    .least(0.0, 50.0)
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
pub fn pill(style: &Style, text: String, kind: Pill) -> View<Message> {
    let button = overlay([label(text)
        .font(meridian_toolkit::HEADING_FONT)
        .align(Align::Center, Align::Center)
        .margin(Sides {
            left: PILL_SIDES,
            right: PILL_SIDES,
            ..Sides::default()
        })])
    .least(0.0, PILL)
    .radius(PILL / 2.0);
    match kind {
        Pill::Plain => button
            .fill(Paint::Current(0.1))
            .hovered_fill(Paint::Current(0.15))
            .pressed_fill(Paint::Current(0.3)),
        Pill::Suggested => button.chosen(style, false),
        Pill::Destructive => button.destructive(style, false),
    }
}

const ROW_BUTTON: f32 = 34.0;

/// A flat round button with an icon, at the end of a row, `tooltip` saying
/// what pressing it does.
pub fn row_button(icon: &str, tooltip: &str, pressed: Message) -> View<Message> {
    overlay([meridian_toolkit::icon(icon, 16.0).align(Align::Center, Align::Center)])
        .least(ROW_BUTTON, ROW_BUTTON)
        .radius(ROW_BUTTON / 2.0)
        .hovered_fill(Paint::Current(0.07))
        .pressed_fill(Paint::Current(0.16))
        .tooltip(tooltip)
        .on_press(pressed)
        .key(icon.to_owned())
}

/// A button with `text`, at the end of a row.
pub fn text_button(text: String) -> View<Message> {
    overlay([label(text)
        .font(meridian_toolkit::HEADING_FONT)
        .align(Align::Center, Align::Center)
        .margin(Sides {
            left: 10.0,
            right: 10.0,
            ..Sides::default()
        })])
    .least(0.0, ROW_BUTTON)
    .radius(8.0)
    .fill(Paint::Current(0.1))
    .hovered_fill(Paint::Current(0.15))
    .pressed_fill(Paint::Current(0.3))
}

/// Minutes after midnight that `key` holds, as an hour and a minute each
/// in a spin button going round, shown as a clock shows them: 07:05.
pub fn time(ui: &Ui, settings: &gio::Settings, key: &'static str) -> View<Message> {
    let minutes = settings.uint(key);
    let (hour, minute) = (minutes / 60, minutes % 60);
    let part = |part: &'static str, value: u32, steps: Steps, minutes: fn(u32, u32) -> u32| {
        let id = format!("{key}:{part}");
        let text = ui
            .draft(&id)
            .map_or_else(|| format!("{value:02}"), str::to_owned);
        let (written, edited) = (settings.clone(), id.clone());
        spin_button(
            &text,
            f64::from(value),
            steps,
            move |text| Message::Draft(edited.clone(), text),
            move |value| {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "an hour or a minute within its steps"
                )]
                let value = value.round() as u32;
                Message::Both(Rc::from([
                    Message::Write(
                        written.clone(),
                        key,
                        minutes(value, written.uint(key)).to_variant(),
                    ),
                    Message::Undraft(id.clone()),
                ]))
            },
        )
        .key(part)
    };
    row([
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
    ])
    .spacing(4.0)
}

/// The name and icon of the app listed by `id`: from its entry while it is
/// installed, which keeps them, and as kept once it is removed.
pub fn app_name_and_icon(
    id: &str,
    entry: Option<&impl IsA<gio::AppInfo>>,
) -> (Option<String>, Option<gio::Icon>) {
    if let Some(entry) = entry {
        meridian_apps::keep(id, entry);
        return (Some(entry.display_name().to_string()), entry.icon());
    }
    let Some(kept) = meridian_apps::kept(id) else {
        return (None, None);
    };
    let icon = kept
        .icon
        .map(|icon| gio::FileIcon::new(&gio::File::for_path(icon)).upcast());
    (Some(kept.name), icon)
}

/// "5 minutes", "1 hour", "45 seconds".
pub fn describe_seconds(seconds: &Variant) -> String {
    let value = seconds.get::<u32>().unwrap_or_default();
    if value.is_multiple_of(3600) {
        let hours = value / 3600;
        ngettext_f(
            "{hours} hour",
            "{hours} hours",
            hours,
            &[("hours", &hours.to_string())],
        )
    } else if value.is_multiple_of(60) {
        let minutes = value / 60;
        ngettext_f(
            "{minutes} minute",
            "{minutes} minutes",
            minutes,
            &[("minutes", &minutes.to_string())],
        )
    } else {
        ngettext_f(
            "{seconds} second",
            "{seconds} seconds",
            value,
            &[("seconds", &value.to_string())],
        )
    }
}

/// Runs `show` now, and whenever the service's properties change or it
/// comes or goes.
pub fn follow(proxy: &gio::DBusProxy, show: impl Fn(&gio::DBusProxy) + 'static) {
    let show = Rc::new(show);
    show(proxy);
    let changed = Rc::clone(&show);
    proxy.connect_local("g-properties-changed", false, move |values| {
        if let Ok(proxy) = values[0].get::<gio::DBusProxy>() {
            changed(&proxy);
        }
        None
    });
    proxy.connect_notify_local(Some("g-name-owner"), move |proxy, _| show(proxy));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_read_in_the_largest_whole_unit() {
        assert_eq!(describe_seconds(&420u32.to_variant()), "7 minutes");
        assert_eq!(describe_seconds(&3600u32.to_variant()), "1 hour");
        assert_eq!(describe_seconds(&45u32.to_variant()), "45 seconds");
    }
}
