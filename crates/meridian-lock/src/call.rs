//! A call on the lock screen, as the phone daemon tells of it: who calls,
//! Answer and Decline while it rings, then mute, the speaker, the keypad
//! and hanging up, all without unlocking. Unlocking hands the call to the
//! Dialer, which the daemon brings up.

use std::{collections::HashMap, rc::Rc, time::Duration};

use meridian_face::look::{DIM, card};
use meridian_i18n::gettext;
use meridian_phone::{Call, Phone, State, Status};
use meridian_records::Records;
use meridian_toolkit::{
    Align, Button, Font, Sender, Timer, View, WidgetInput, WidgetLayout, WidgetLook, avatar,
    column, icon_button, label, row,
};

const AVATAR: f32 = 64.0;
const BUTTON: f32 = 56.0;
const KEY: f32 = 52.0;
const NAME_FONT: Font = Font::HEADING.size(17.0);
const KEYS: [char; 12] = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '*', '0', '#'];

/// What the phone and the card tell the lock.
#[derive(Clone)]
pub enum Told {
    Connected(Phone, Status),
    Changed(Status),
    /// Whose `number` is, by the name it is saved by.
    Named(String, Option<String>),
    Answer,
    HangUp,
    Mute,
    Speaker,
    Keypad,
    Key(char),
    Tick,
}

pub struct Calls {
    tell: Rc<dyn Fn(Told)>,
    tick: Box<dyn Fn() -> Timer>,
    phone: Option<Phone>,
    following: glib::JoinHandle<()>,
    status: Status,
    names: HashMap<String, Option<String>>,
    keypad: bool,
    now: i64,
    ticking: Option<Timer>,
}

fn now() -> i64 {
    glib::real_time() / 1_000_000
}

impl Drop for Calls {
    fn drop(&mut self) {
        self.following.abort();
    }
}

impl Calls {
    /// Follows the phone, telling the lock through `sender` as `wrap`
    /// makes messages of it.
    pub fn follow<M: Clone + 'static>(sender: &Sender<M>, wrap: fn(Told) -> M) -> Self {
        let told = sender.clone();
        let tell: Rc<dyn Fn(Told)> = Rc::new(move |said| told.send(wrap(said)));
        let ticker = sender.clone();
        let tick = Box::new(move || ticker.every(Duration::from_secs(1), wrap(Told::Tick)));
        let connected = Rc::clone(&tell);
        let following = glib::spawn_future_local(async move {
            let phone = match Phone::session().await {
                Ok(phone) => phone,
                Err(error) => {
                    tracing::warn!("no phone to show calls of: {error}");
                    return;
                }
            };
            // Followed before the status is read, for no change to fall
            // between the two.
            let changes = phone
                .follow()
                .await
                .inspect_err(|error| tracing::warn!("the calls are not followed: {error}"));
            match phone.status().await {
                Ok(status) => connected(Told::Connected(phone, status)),
                Err(error) => {
                    tracing::debug!("no calls to show: {error}");
                    return;
                }
            }
            let Ok(mut changes) = changes else {
                return;
            };
            while let Some(status) = changes.next().await {
                connected(Told::Changed(status));
            }
        });
        Self {
            tell,
            tick,
            phone: None,
            following,
            status: Status::default(),
            names: HashMap::new(),
            keypad: false,
            now: now(),
            ticking: None,
        }
    }

    pub fn update(&mut self, told: Told) {
        match told {
            Told::Connected(phone, status) => {
                self.phone = Some(phone);
                self.changed(status);
            }
            Told::Changed(status) => self.changed(status),
            Told::Named(number, name) => {
                self.names.insert(number, name);
            }
            Told::Tick => self.now = now(),
            Told::Keypad => self.keypad = !self.keypad,
            Told::Answer => {
                if let Some(call) = self.status.ringing().cloned() {
                    self.ask(async move |phone| {
                        if call.state == State::Waiting {
                            phone.swap().await
                        } else {
                            phone.answer(&call.id).await
                        }
                    });
                }
            }
            Told::HangUp => {
                if let Some(call) = self.shown().cloned() {
                    self.ask(async move |phone| phone.hang_up(&call.id).await);
                }
            }
            Told::Mute => {
                let muted = !self.status.muted;
                self.ask(async move |phone| phone.set_muted(muted).await);
            }
            Told::Speaker => {
                let on = !self.status.speaker;
                self.ask(async move |phone| phone.set_speaker(on).await);
            }
            Told::Key(key) => {
                if let Some(call) = self.shown().cloned() {
                    self.ask(async move |phone| phone.tones(&call.id, &key.to_string()).await);
                }
            }
        }
    }

    fn ask(&self, asked: impl AsyncFnOnce(Phone) -> Result<(), meridian_phone::Error> + 'static) {
        let Some(phone) = self.phone.clone() else {
            return;
        };
        glib::spawn_future_local(async move {
            if let Err(error) = asked(phone).await {
                tracing::warn!("the phone did not do as asked: {error}");
            }
        });
    }

    fn changed(&mut self, status: Status) {
        for call in &status.calls {
            if self.names.contains_key(&call.number) {
                continue;
            }
            self.names.insert(call.number.clone(), None);
            let (tell, number) = (Rc::clone(&self.tell), call.number.clone());
            glib::spawn_future_local(async move {
                let named = match Records::session().await {
                    Ok(records) => records.named(&number).await,
                    Err(error) => Err(error),
                };
                match named {
                    Ok(named) => tell(Told::Named(number, named.map(|named| named.name))),
                    Err(error) => tracing::debug!("cannot read whose number {number} is: {error}"),
                }
            });
        }
        if status.calls.is_empty() {
            self.keypad = false;
            self.ticking = None;
        } else if self.ticking.is_none() {
            self.now = now();
            self.ticking = Some((self.tick)());
        }
        self.status = status;
    }

    fn shown(&self) -> Option<&Call> {
        self.status.ringing().or_else(|| self.status.shown())
    }

    /// The card, while there is a call; its buttons tell the lock as `wrap`
    /// makes messages of what they say.
    pub fn card<M: Clone + 'static>(&self, wrap: fn(Told) -> M) -> Option<View<M>> {
        let call = self.shown()?;
        let name = self.names.get(&call.number).cloned().flatten();
        let ringing = call.state.rings();
        let state = match call.state {
            State::Dialing | State::RingingOut => gettext("Calling…"),
            State::RingingIn | State::Waiting => gettext("Incoming Call"),
            State::Held => gettext("On Hold"),
            State::Active => talked(call.answered.map_or(0, |answered| self.now - answered)),
            State::Ended => gettext("Call Ended"),
        };
        let who = column![
            avatar(AVATAR, name.as_deref().unwrap_or_default()).align(Align::Center, Align::Start),
            label(name.clone().unwrap_or_else(|| call.number.clone()))
                .font(NAME_FONT)
                .ellipsize()
                .align(Align::Center, Align::Start),
            ..name.map(|_| label(call.number.clone())
                .opacity(DIM)
                .align(Align::Center, Align::Start)),
            label(state).opacity(DIM).align(Align::Center, Align::Start),
        ]
        .spacing(4.0);
        let round = |name: &str, called: String, told: Told| -> Button<M> {
            icon_button(name, called)
                .min_size(BUTTON, BUTTON)
                .radius(BUTTON / 2.0)
                .on_press(wrap(told))
                // The typing stays with the password.
                .focusable(false)
        };
        let toggled = |button: Button<M>, on: bool| if on { button.suggested() } else { button };
        let actions: View<M> = if ringing {
            row![
                round("call-stop-symbolic", gettext("Decline"), Told::HangUp).destructive(),
                round("call-start-symbolic", gettext("Answer"), Told::Answer).suggested(),
            ]
            .spacing(72.0)
            .align(Align::Center, Align::Center)
            .into()
        } else {
            column![
                row![
                    toggled(
                        round(
                            "microphone-sensitivity-muted-symbolic",
                            gettext("Mute"),
                            Told::Mute
                        ),
                        self.status.muted,
                    )
                    .enabled(self.status.can_mute),
                    toggled(
                        round("audio-speakers-symbolic", gettext("Speaker"), Told::Speaker),
                        self.status.speaker,
                    )
                    .enabled(self.status.can_speak),
                    toggled(
                        round("input-dialpad-symbolic", gettext("Keypad"), Told::Keypad),
                        self.keypad,
                    ),
                ]
                .spacing(16.0)
                .align(Align::Center, Align::Center),
                ..self.keypad.then(|| keys(wrap)),
                round("call-stop-symbolic", gettext("Hang Up"), Told::HangUp)
                    .destructive()
                    .align(Align::Center, Align::Center),
            ]
            .spacing(16.0)
            .into()
        };
        Some(card(column![who, actions].spacing(20.0).into()))
    }
}

fn keys<M: Clone + 'static>(wrap: fn(Told) -> M) -> View<M> {
    let rows = KEYS.chunks(3).map(|keys| -> View<M> {
        row(keys.iter().map(|&key| -> View<M> {
            meridian_toolkit::button(key.to_string())
                .flat()
                .min_size(KEY, KEY)
                .radius(KEY / 2.0)
                .on_press(wrap(Told::Key(key)))
                .focusable(false)
                .into()
        }))
        .spacing(12.0)
        .align(Align::Center, Align::Center)
        .into()
    });
    column(rows).spacing(8.0).into()
}

fn talked(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::talked;

    #[test]
    fn a_call_s_length_reads_as_a_clock() {
        assert_eq!(talked(42), "00:42");
        assert_eq!(talked(3725), "1:02:05");
    }
}
