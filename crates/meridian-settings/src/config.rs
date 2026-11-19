//! Meridian's settings files, as the pages show and change them.
//!
//! A change is written on a thread of its own, in order, so the window
//! goes on drawing while the disk syncs it. Until its last write is made a
//! group shows as changed; once it is, or if it failed, as its file has it.

use meridian_i18n::tr;
use std::{any::Any, cell::RefCell, collections::HashMap, rc::Rc};

use meridian_config::{Group, Store, Writer, groups::DeviceSettings};
use meridian_toolkit::{
    Sender, Steps, View, Widget, WidgetInput, WidgetLayout, combo_row, list_row, slider, spin_row,
    switch_row,
};

use crate::window::{Message, Ui};

thread_local! {
    static WRITER: RefCell<Option<Writing>> = const { RefCell::new(None) };
    static PENDING: RefCell<Pending> = RefCell::new(HashMap::new());
    static REFRESH: RefCell<Option<Sender<Message>>> = const { RefCell::new(None) };
}

type Pending = HashMap<&'static str, (usize, Rc<dyn Any>)>;

struct Writing {
    writer: Writer,
    made: async_channel::Sender<(&'static str, Option<String>)>,
}

/// Has the window shown again as any settings file changes, by Settings
/// or anything else.
pub fn follow(sender: &Sender<Message>) {
    REFRESH.set(Some(sender.clone()));
    let sender = sender.clone();
    let following = meridian_loop::follow_every(&Store::desktop(), move |changed| {
        if changed.includes(DeviceSettings::NAME) {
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

/// Group `G` as it is, or as the writes on their way leave it.
pub fn get<G: Group>() -> G {
    let pending =
        PENDING.with_borrow(|pending| pending.get(G::NAME).map(|(_, group)| Rc::clone(group)));
    match pending.and_then(|group| group.downcast::<G>().ok()) {
        Some(group) => G::clone(&group),
        None => store().get(),
    }
}

/// Changes group `G` as `change` does, after the writes asked for before.
pub fn change<G: Group + Send>(change: impl FnOnce(&mut G) + Clone + Send + 'static) {
    let was = get::<G>();
    let mut now = was.clone();
    change.clone()(&mut now);
    if now == was {
        return;
    }
    PENDING.with_borrow_mut(|pending| {
        let (count, group) = pending.entry(G::NAME).or_insert_with(|| (0, Rc::new(())));
        *count += 1;
        *group = Rc::new(now);
    });
    WRITER.with_borrow_mut(|writing| {
        let writing = writing.get_or_insert_with(start_writing);
        let made = writing.made.clone();
        writing
            .writer
            .update(store(), change, move |written: Result<G, _>| {
                let _ = made.send_blocking((G::NAME, written.err().map(|error| error.to_string())));
            });
    });
}

fn start_writing() -> Writing {
    let (made, heard) = async_channel::unbounded();
    meridian_loop::spawn(async move {
        while let Ok((name, failed)) = heard.recv().await {
            if let Some(error) = failed {
                tracing::warn!("{name} was not changed: {error}");
            }
            PENDING.with_borrow_mut(|pending| {
                if let Some((count, _)) = pending.get_mut(name) {
                    *count -= 1;
                    if *count == 0 {
                        pending.remove(name);
                    }
                }
            });
            REFRESH.with_borrow(|refresh| {
                if let Some(refresh) = refresh {
                    refresh.send(Message::Refresh);
                }
            });
        }
    });
    let writer = Writer::start()
        .unwrap_or_else(|error| panic!("the settings writer's thread did not start: {error}"));
    Writing { writer, made }
}

/// A message changing group `G` as `change` does, as a row tells it.
pub fn changing<G: Group + Send>(change: impl Fn(&mut G) + Clone + Send + 'static) -> Message {
    Message::Choose(Rc::new(move || self::change::<G>(change.clone())))
}

/// Whether the administrator locked what `change` changes in group `G`, so
/// that a row over it cannot change it.
pub fn locked<G: Group>(change: impl FnOnce(&mut G)) -> bool {
    store().is_locked(change)
}

/// A row's `subtitle`, or, while it is `locked`, why it cannot be changed.
pub fn subtitle_of(locked: bool, subtitle: impl Into<String>) -> String {
    if locked {
        tr!("set-by-the-administrator")
    } else {
        subtitle.into()
    }
}

/// A switch row over the flag `field` of group `G`, flipping it as it is
/// pressed; `key` names the row on its page.
pub fn switch<G: Group + Send>(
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
pub fn spin<G: Group + Send>(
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
pub trait Number: Copy + Send + 'static {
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
pub fn scale<G: Group + Send, T: Number>(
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
        .in_form()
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
pub fn number_choices<G: Group + Send>(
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
pub fn choices<G: Group + Send, T: PartialEq + Clone + Send + 'static>(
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
