//! A SIM that waits for its PIN: asked for on a card, with the tries left,
//! and for the PUK and a new PIN once those ran out. A PIN that opened a
//! SIM is kept, in memory only, until the session ends, and opens the same
//! SIM again without asking when it locks again, as it does whenever the
//! modem restarts. A card left is not put up again until it is asked for.

use std::collections::{HashMap, HashSet};

use meridian_i18n::{gettext, gettext_f, ngettext_f};
use meridian_modem::{Lock, Sim, State};
use meridian_toolkit::Secret;

use super::Network;
use crate::{
    bar::{Bars, Message},
    question::{Answer, Asked, Question, Typed},
};

const DIGITS: usize = 8;

#[derive(Clone)]
pub(in crate::bar) enum Heard {
    Pin(u64, Secret),
    Puk(u64, Secret),
    NewPin(u64, Secret, Secret),
    Left(u64),
    Answered(String, Option<Secret>),
}

fn heard(heard: Heard) -> Message {
    super::heard(super::Heard::SimLock(heard))
}

struct Card {
    id: u64,
    sim: String,
    lock: Lock,
    tries: Option<u32>,
    asked: Asked,
}

#[derive(Default)]
pub(super) struct SimLock {
    pins: HashMap<String, Secret>,
    card: Option<Card>,
    cards: u64,
    left: HashSet<String>,
    sending: bool,
    opened: Option<String>,
}

impl SimLock {
    pub(super) fn ask_again(&mut self) {
        self.left.clear();
    }

    fn take_card(&mut self) {
        if let Some(card) = self.card.take() {
            card.asked.dismiss();
        }
    }
}

fn tries_left(tries: Option<u32>) -> Option<String> {
    let tries = tries?;
    Some(ngettext_f(
        "{count} try left.",
        "{count} tries left.",
        tries,
        &[("count", &tries.to_string())],
    ))
}

fn question(sim: &Sim, lock: Lock, tries: Option<u32>) -> Question {
    let (heading, body, answer) = if lock == Lock::Puk {
        (
            gettext("SIM PUK"),
            gettext(
                "The SIM is blocked after too many wrong PINs. Enter its PUK, which its operator gives out.",
            ),
            gettext("_Next"),
        )
    } else if sim.operator.is_empty() {
        (
            gettext("SIM PIN"),
            gettext("Enter the PIN of the SIM."),
            gettext("_Unlock"),
        )
    } else {
        (
            gettext("SIM PIN"),
            gettext_f(
                "Enter the PIN of the SIM from {operator}.",
                &[("operator", &sim.operator)],
            ),
            gettext("_Unlock"),
        )
    };
    Question {
        heading,
        body: std::iter::once(body)
            .chain(tries_left(tries))
            .collect::<Vec<_>>()
            .join(" "),
        answer,
        kind: Answer::Suggested,
        answer_by_default: true,
        typed: Typed::Pin(DIGITS),
    }
}

impl Network {
    fn locked_sim(&self) -> Option<(Sim, Lock, Option<u32>)> {
        let modem = self
            .tile_modem()
            .filter(|modem| modem.state == State::Locked)
            .filter(|modem| matches!(modem.lock, Lock::Pin | Lock::Puk))?;
        Some((modem.sim.clone()?, modem.lock, modem.tries))
    }
}

impl Bars {
    pub(super) fn check_sim_lock(&mut self) {
        let network = &mut self.center.network;
        let Some((sim, lock, tries)) = network.locked_sim() else {
            network.sim_lock.take_card();
            network.sim_lock.left.clear();
            network.sim_lock.opened = None;
            return;
        };
        let kept = &mut network.sim_lock;
        if kept.sending || kept.opened.as_ref() == Some(&sim.path) {
            return;
        }
        if (kept.card.as_ref())
            .is_some_and(|card| (&card.sim, card.lock, card.tries) == (&sim.path, lock, tries))
        {
            return;
        }
        kept.take_card();
        // Never with the last try, which a PIN changed elsewhere would
        // cost.
        if lock == Lock::Pin
            && tries.is_none_or(|tries| tries > 1)
            && let Some(pin) = kept.pins.remove(&sim.iccid)
        {
            self.send_pin(&sim, pin);
            return;
        }
        if kept.left.contains(&sim.path) {
            return;
        }
        kept.cards += 1;
        let id = kept.cards;
        let (answered, left) = (self.sender.clone(), self.sender.clone());
        let asked = question(&sim, lock, tries).ask_or_leave(
            &self.shell.questions,
            move |typed| {
                answered.send(heard(if lock == Lock::Puk {
                    Heard::Puk(id, typed)
                } else {
                    Heard::Pin(id, typed)
                }));
            },
            move || left.send(heard(Heard::Left(id))),
        );
        self.center.network.sim_lock.card = Some(Card {
            id,
            sim: sim.path,
            lock,
            tries,
            asked,
        });
    }

    fn send_pin(&mut self, sim: &Sim, pin: Secret) {
        let network = &mut self.center.network;
        let Some(connection) = network.connection.clone() else {
            return;
        };
        network.sim_lock.sending = true;
        let (sender, sim) = (self.sender.clone(), sim.clone());
        glib::spawn_future_local(async move {
            let opened = meridian_modem::send_pin(&connection, &sim.path, pin.as_str()).await;
            if let Err(error) = &opened {
                tracing::warn!("the SIM was not unlocked: {error}");
            }
            sender.send(heard(Heard::Answered(sim.iccid, opened.ok().map(|()| pin))));
        });
    }

    pub(super) fn sim_lock_heard(&mut self, event: Heard) {
        let network = &mut self.center.network;
        let locked = network.locked_sim().map(|(sim, _, _)| sim);
        let kept = &mut network.sim_lock;
        // Of the card up: one taken away is still heard of as left.
        let up = |kept: &SimLock, id: u64| kept.card.as_ref().is_some_and(|card| card.id == id);
        match event {
            Heard::Pin(id, pin) => {
                if !up(kept, id) {
                    return;
                }
                let card = kept.card.take();
                if let Some(sim) =
                    locked.filter(|sim| card.is_some_and(|card| card.sim == sim.path))
                {
                    self.send_pin(&sim, pin);
                }
            }
            Heard::Puk(id, puk) => {
                if !up(kept, id) {
                    return;
                }
                let (answered, left) = (self.sender.clone(), self.sender.clone());
                let question = Question {
                    heading: gettext("New SIM PIN"),
                    body: gettext("Choose a new PIN for the SIM, of 4 to 8 digits."),
                    answer: gettext("_Unlock"),
                    kind: Answer::Suggested,
                    answer_by_default: true,
                    typed: Typed::Pin(DIGITS),
                };
                let asked = question.ask_or_leave(
                    &self.shell.questions,
                    move |pin| answered.send(heard(Heard::NewPin(id, puk, pin))),
                    move || left.send(heard(Heard::Left(id))),
                );
                if let Some(card) = &mut self.center.network.sim_lock.card {
                    card.asked = asked;
                }
            }
            Heard::NewPin(id, puk, pin) => {
                if !up(kept, id) {
                    return;
                }
                let card = kept.card.take();
                let (Some(connection), Some(sim)) = (
                    network.connection.clone(),
                    locked.filter(|sim| card.is_some_and(|card| card.sim == sim.path)),
                ) else {
                    return;
                };
                network.sim_lock.sending = true;
                let sender = self.sender.clone();
                glib::spawn_future_local(async move {
                    let opened = meridian_modem::send_puk(
                        &connection,
                        &sim.path,
                        puk.as_str(),
                        pin.as_str(),
                    )
                    .await;
                    if let Err(error) = &opened {
                        tracing::warn!("the SIM was not unblocked: {error}");
                    }
                    sender.send(heard(Heard::Answered(sim.iccid, opened.ok().map(|()| pin))));
                });
            }
            Heard::Left(id) => {
                if up(kept, id)
                    && let Some(card) = kept.card.take()
                {
                    kept.left.insert(card.sim);
                }
            }
            Heard::Answered(iccid, pin) => {
                kept.sending = false;
                match pin {
                    Some(pin) => {
                        kept.opened = locked.map(|sim| sim.path);
                        if !iccid.is_empty() {
                            kept.pins.insert(iccid, pin);
                        }
                    }
                    None => self.check_sim_lock(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_tells_the_tries_left_and_the_operator() {
        let sim = Sim {
            operator: "Home Mobile".to_owned(),
            ..Sim::default()
        };
        assert_eq!(
            question(&sim, Lock::Pin, Some(2)).body,
            "Enter the PIN of the SIM from Home Mobile. 2 tries left."
        );
        assert_eq!(
            question(&Sim::default(), Lock::Pin, None).body,
            "Enter the PIN of the SIM."
        );
        let blocked = question(&sim, Lock::Puk, Some(1));
        assert_eq!(blocked.heading, "SIM PUK");
        assert!(blocked.body.ends_with("1 try left."));
    }
}
