//! meridian-haptics-v1 and the vibration motor: felt for what the
//! session's own clients tell of, and for Meridian's own gestures, each
//! kind only while the sound settings have it on. The motor is the
//! backend's; a test's fake one keeps what it was made to feel.

use std::time::Duration;

use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use wayland_server::{Client, DataInit, DisplayHandle, New, Resource, WEnum, backend::ClientId};

use crate::{
    dispatch::{Binds, Requests},
    protocols::haptics::meridian_haptics_v1::{self, MeridianHapticsV1},
    security::unsandboxed,
    state::State,
};

/// What the motor is made to feel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feel {
    /// A long press took hold.
    Press,
    /// A gesture passed the point where it acts.
    Edge,
    /// An on-screen key went down.
    Key,
    /// A switch or tile turned, or a slider reached an end.
    Control,
    Notification,
    /// A call or an alarm.
    Urgent,
}

impl Feel {
    pub const ALL: [Self; 6] = [
        Self::Press,
        Self::Edge,
        Self::Key,
        Self::Control,
        Self::Notification,
        Self::Urgent,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Press => "press",
            Self::Edge => "edge",
            Self::Key => "key",
            Self::Control => "control",
            Self::Notification => "notification",
            Self::Urgent => "urgent",
        }
    }
}

const URGENT_PULSES: u32 = 3;
const URGENT_EVERY: Duration = Duration::from_millis(700);

#[derive(Debug, Default)]
pub struct Haptics {
    bound: Vec<MeridianHapticsV1>,
    fake: Option<Vec<Feel>>,
    urgent: Option<RegistrationToken>,
}

impl Haptics {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, MeridianHapticsV1, _>(1, HapticsGlobal);
        Self::default()
    }
}

impl State {
    pub(crate) fn has_motor(&self) -> bool {
        self.haptics.fake.is_some() || self.backend.has_motor()
    }

    pub(crate) fn feel(&mut self, feel: Feel) {
        let vibration = self.shell.desktop.vibration;
        let on = match feel {
            Feel::Press => vibration.long_press,
            Feel::Edge => vibration.edges,
            Feel::Key => vibration.keys,
            Feel::Control => vibration.controls,
            Feel::Notification | Feel::Urgent => true,
        };
        if !on {
            return;
        }
        if feel == Feel::Urgent {
            self.stop_feeling();
            self.repeat_urgent();
        }
        self.pulse(feel);
    }

    fn pulse(&mut self, feel: Feel) {
        match &mut self.haptics.fake {
            Some(felt) => felt.push(feel),
            None => self.backend.feel(feel),
        }
    }

    fn repeat_urgent(&mut self) {
        let mut left = URGENT_PULSES - 1;
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(URGENT_EVERY),
            move |_, (), state: &mut State| {
                state.pulse(Feel::Urgent);
                left -= 1;
                if left > 0 {
                    return TimeoutAction::ToDuration(URGENT_EVERY);
                }
                state.haptics.urgent = None;
                TimeoutAction::Drop
            },
        );
        match timer {
            Ok(timer) => self.haptics.urgent = Some(timer),
            Err(error) => tracing::warn!("an urgent feel buzzes once: {error}"),
        }
    }

    pub(crate) fn stop_feeling(&mut self) {
        if let Some(timer) = self.haptics.urgent.take() {
            self.loop_handle.remove(timer);
        }
        self.backend.stop_feeling(Feel::Urgent);
    }

    pub(crate) fn tell_motor(&self) {
        let present = u32::from(self.has_motor());
        for bound in &self.haptics.bound {
            bound.motor(present);
        }
    }

    pub(crate) fn fake_motor(&mut self, there: bool) {
        self.haptics.fake = there.then(Vec::new);
        self.tell_motor();
    }

    pub(crate) fn felt(&mut self) -> Vec<Feel> {
        self.haptics
            .fake
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }
}

#[derive(Debug)]
struct HapticsGlobal;

impl Binds<MeridianHapticsV1> for HapticsGlobal {
    fn bind(
        &self,
        state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianHapticsV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let bound = data_init.init(resource, Bound);
        bound.motor(u32::from(state.has_motor()));
        state.haptics.bound.push(bound);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Bound;

impl Requests<MeridianHapticsV1> for Bound {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianHapticsV1,
        request: meridian_haptics_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            meridian_haptics_v1::Request::Feel {
                feel: WEnum::Value(asked),
            } => {
                let feel = match asked {
                    meridian_haptics_v1::Feel::Press => Feel::Press,
                    meridian_haptics_v1::Feel::Edge => Feel::Edge,
                    meridian_haptics_v1::Feel::Key => Feel::Key,
                    meridian_haptics_v1::Feel::Control => Feel::Control,
                    meridian_haptics_v1::Feel::Notification => Feel::Notification,
                    meridian_haptics_v1::Feel::Urgent => Feel::Urgent,
                    _ => return,
                };
                state.feel(feel);
            }
            meridian_haptics_v1::Request::Stop => state.stop_feeling(),
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianHapticsV1) {
        state
            .haptics
            .bound
            .retain(|bound| bound.id() != resource.id());
    }
}
