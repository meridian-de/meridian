//! Meridian's settings files, as the pages show and change them.

use std::rc::Rc;

use meridian_config::{Group, Store, groups::DeviceSettings};
use meridian_i18n::gettext;
use meridian_toolkit::{
    Sender, Steps, View, Widget, WidgetInput, WidgetLayout, combo_row, list_row, slider, spin_row,
    switch_row,
};

use crate::window::{Message, Ui};

/// Has the window shown again as any settings file changes, by Settings
/// or anything else.
pub fn follow(sender: &Sender<Message>) {
    let sender = sender.clone();
    let following = meridian_loop::follow_every(&Store::desktop(), move |changed| {
        if changed.iter().any(|name| name == DeviceSettings::NAME) {
            meridian_device::forget();
        }
        sender.send(Message::Refresh);
    });
    if let Some(following) = following {
        following.keep();
    }
}

/// The settings files, with the defaults of the device the session is on.
pub fn store() -> Store {
    Store::desktop().on(meridian_device::current())
}

/// Group `G` as it is.
pub fn get<G: Group>() -> G {
    store().get()
}

/// Changes group `G` as `change` does.
pub fn change<G: Group>(change: impl FnOnce(&mut G)) {
    if let Err(error) = store().update(change) {
        tracing::warn!("{} was not changed: {error}", G::NAME);
    }
}

/// A message changing group `G` as `change` does, as a row tells it.
pub fn changing<G: Group>(change: impl Fn(&mut G) + 'static) -> Message {
    Message::Choose(Rc::new(move || self::change::<G>(&change)))
}

/// Whether the administrator locked what `change` changes in group `G`, so
/// that a row over it cannot change it.
pub fn locked<G: Group>(change: impl FnOnce(&mut G)) -> bool {
    store().is_locked(change)
}

/// A row's `subtitle`, or, while it is `locked`, why it cannot be changed.
pub fn subtitle_of(locked: bool, subtitle: impl Into<String>) -> String {
    if locked {
        gettext("Set by the administrator")
    } else {
        subtitle.into()
    }
}

/// A switch row over the flag `field` of group `G`, flipping it as it is
/// pressed; `key` names the row on its page.
pub fn switch<G: Group>(
    field: fn(&mut G) -> &mut bool,
    key: &'static str,
    title: impl Into<String>,
    subtitle: impl Into<String>,
) -> View<Message> {
    let on = *field(&mut get::<G>());
    let locked = locked::<G>(|group| *field(group) = !on);
    switch_row(title, on, changing::<G>(move |group| *field(group) = !on))
        .subtitle(subtitle_of(locked, subtitle))
        .key(key)
        .enabled(!locked)
        .into()
}

/// A spin row over the number `field` of group `G`, kept within `steps`.
pub fn spin<G: Group>(
    field: fn(&mut G) -> &mut u32,
    key: &'static str,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    steps: Steps,
) -> View<Message> {
    let set = *field(&mut get::<G>());
    let locked = locked::<G>(|group| *field(group) = set.wrapping_add(1));
    spin_row(title, f64::from(set), steps, move |value| {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "whole numbers within a spin row's steps"
        )]
        let value = value.round().max(0.0) as u32;
        changing::<G>(move |group| *field(group) = value)
    })
    .subtitle(subtitle_of(locked, subtitle))
    .key(key)
    .enabled(!locked)
    .into()
}

const SCALE: f32 = 200.0;

/// A number a slider sets.
pub trait Number: Copy + 'static {
    fn to_f64(self) -> f64;
    fn from_f64(value: f64) -> Self;
}

impl Number for f64 {
    fn to_f64(self) -> f64 {
        self
    }

    fn from_f64(value: f64) -> Self {
        value
    }
}

impl Number for u32 {
    fn to_f64(self) -> f64 {
        f64::from(self)
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a whole number within a slider's ends"
    )]
    fn from_f64(value: f64) -> Self {
        value.round().max(0.0) as u32
    }
}

/// A row with its `title`, `subtitle` and a slider over the number `field`
/// of group `G`, from `lower` to `upper`. It is written as the slider is let go:
/// each write of a file is kept as the version before the next.
pub fn scale<G: Group, T: Number>(
    ui: &Ui,
    field: fn(&mut G) -> &mut T,
    key: &'static str,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    (lower, upper): (f64, f64),
) -> View<Message> {
    let set = field(&mut get::<G>()).to_f64();
    // The farther end, which is never the value set.
    let other = T::from_f64(if set - lower < upper - set {
        upper
    } else {
        lower
    });
    let locked = locked::<G>(|group| *field(group) = other);
    let value = (ui.sliding(key)).unwrap_or(set);
    #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
    let share = ((value - lower) / (upper - lower)) as f32;
    list_row(title)
        .suffixes([slider(share, move |share, held| {
            let value = lower + f64::from(share) * (upper - lower);
            if held {
                Message::Sliding(key, Some(value))
            } else {
                Message::Both(Rc::from([
                    Message::Sliding(key, None),
                    changing::<G>(move |group| *field(group) = T::from_f64(value)),
                ]))
            }
        })
        .min_size(SCALE, 0.0)])
        .subtitle(subtitle_of(locked, subtitle))
        .key(key)
        .enabled(!locked)
        .into()
}

/// A combo row over the number `field` of group `G`, offering each of
/// `offered` as `label` writes it. A value set elsewhere that is not among
/// them is offered too, since the row always shows what is set.
pub fn number_choices<G: Group>(
    field: fn(&mut G) -> &mut u32,
    key: &'static str,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    offered: &[u32],
    label: fn(u32) -> String,
) -> View<Message> {
    let set = *field(&mut get::<G>());
    let mut values = offered.to_vec();
    if !values.contains(&set) {
        values.push(set);
    }
    let labelled = values
        .into_iter()
        .map(|value| (value, label(value)))
        .collect();
    choices(field, key, title, subtitle, labelled)
}

/// A combo row over `field` of group `G`, which takes one of `choices`,
/// each with its label.
pub fn choices<G: Group, T: PartialEq + Clone + 'static>(
    field: fn(&mut G) -> &mut T,
    key: &'static str,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    choices: Vec<(T, String)>,
) -> View<Message> {
    let chosen = field(&mut get::<G>()).clone();
    let (values, labels): (Vec<T>, Vec<String>) = choices.into_iter().unzip();
    let locked = (values.iter().find(|value| **value != chosen).cloned())
        .is_some_and(|other| locked::<G>(|group| *field(group) = other));
    let at = values
        .iter()
        .position(|value| *value == chosen)
        .unwrap_or_default();
    let values = Rc::new(values);
    combo_row(title, &labels, at, move |at| {
        let value = values[at].clone();
        changing::<G>(move |group| *field(group) = value.clone())
    })
    .subtitle(subtitle_of(locked, subtitle))
    .key(key)
    .enabled(!locked)
    .into()
}
