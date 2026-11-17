//! The Meridian session's phone: the calls the modem has, and what can be
//! done with them and with text messages, which the phone daemon answers
//! for over the session bus. The lock screen, the Dialer and Messages ask
//! it; what was said and with whom is kept in the records.

use std::{pin::pin, time::Duration};

use futures_util::{
    Stream, StreamExt,
    future::{Either, select},
};
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection, MatchRule, Message, MessageStream,
    fdo::{DBusProxy, NameOwnerChangedStream},
    names::{BusName, OwnedUniqueName},
    proxy::CacheProperties,
    zvariant::{DynamicType, Type},
};

/// The phone daemon's name on the session bus.
pub const NAME: &str = "org.meridian.Phone";
/// The path of its one object.
pub const PATH: &str = "/org/meridian/Phone";
pub const INTERFACE: &str = "org.meridian.Phone";
/// How long a call to the daemon is waited for.
const ANSWER_WAIT: Duration = Duration::from_secs(25);

/// What the daemon's object answers to.
pub const INTROSPECTION: &str = r#"<node>
  <interface name="org.meridian.Phone">
    <method name="Status">
      <arg name="status" type="(ba(ssbuxx)bbbb)" direction="out"/>
    </method>
    <method name="Dial">
      <arg name="number" type="s" direction="in"/>
      <arg name="call" type="s" direction="out"/>
    </method>
    <method name="Answer">
      <arg name="call" type="s" direction="in"/>
    </method>
    <method name="HangUp">
      <arg name="call" type="s" direction="in"/>
    </method>
    <method name="Swap"/>
    <method name="Tones">
      <arg name="call" type="s" direction="in"/>
      <arg name="keys" type="s" direction="in"/>
    </method>
    <method name="SetSpeaker">
      <arg name="on" type="b" direction="in"/>
    </method>
    <method name="SetMuted">
      <arg name="muted" type="b" direction="in"/>
    </method>
    <method name="Send">
      <arg name="number" type="s" direction="in"/>
      <arg name="text" type="s" direction="in"/>
      <arg name="id" type="x" direction="out"/>
    </method>
    <method name="Reading">
      <arg name="number" type="s" direction="in"/>
    </method>
    <signal name="Changed">
      <arg name="status" type="(ba(ssbuxx)bbbb)"/>
    </signal>
  </interface>
</node>"#;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the phone daemon did not answer: {0}")]
    Bus(#[from] zbus::Error),
    #[error("the phone daemon answered {method} with {got}")]
    Reply { method: &'static str, got: String },
    #[error("the phone daemon did not answer {0} in time")]
    TimedOut(&'static str),
}

/// Where a call is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Dialing,
    /// Ringing on the other side.
    RingingOut,
    /// Ringing here.
    RingingIn,
    Active,
    Held,
    /// Ringing here while another call is under way.
    Waiting,
    Ended,
}

impl State {
    /// As `ModemManager`'s `MMCallState` has it.
    pub fn of_modem(state: i32) -> Self {
        match state {
            0 | 1 => Self::Dialing,
            2 => Self::RingingOut,
            3 => Self::RingingIn,
            4 => Self::Active,
            5 => Self::Held,
            6 => Self::Waiting,
            _ => Self::Ended,
        }
    }

    pub fn wire(self) -> u32 {
        match self {
            Self::Dialing => 0,
            Self::RingingOut => 1,
            Self::RingingIn => 2,
            Self::Active => 3,
            Self::Held => 4,
            Self::Waiting => 5,
            Self::Ended => 6,
        }
    }

    pub fn of(wire: u32) -> Self {
        match wire {
            0 => Self::Dialing,
            1 => Self::RingingOut,
            2 => Self::RingingIn,
            3 => Self::Active,
            4 => Self::Held,
            5 => Self::Waiting,
            _ => Self::Ended,
        }
    }

    /// Whether it rings here, waiting to be answered or declined.
    pub fn rings(self) -> bool {
        matches!(self, Self::RingingIn | Self::Waiting)
    }
}

/// A call the modem has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// What the daemon knows it by.
    pub id: String,
    pub number: String,
    pub incoming: bool,
    pub state: State,
    /// Seconds since the epoch it began at, and it was answered at.
    pub began: i64,
    pub answered: Option<i64>,
}

/// A call as it goes over the bus: id, number, incoming, state, began and
/// answered (0 while not).
pub type WireCall = (String, String, bool, u32, i64, i64);

impl Call {
    pub fn wire(&self) -> WireCall {
        (
            self.id.clone(),
            self.number.clone(),
            self.incoming,
            self.state.wire(),
            self.began,
            self.answered.unwrap_or(0),
        )
    }

    pub fn of((id, number, incoming, state, began, answered): WireCall) -> Self {
        Self {
            id,
            number,
            incoming,
            state: State::of(state),
            began,
            answered: (answered != 0).then_some(answered),
        }
    }
}

/// Everything the phone is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// Whether there is a modem that makes calls.
    pub modem: bool,
    pub calls: Vec<Call>,
    /// Whether the call can play from the speaker, and does.
    pub can_speak: bool,
    pub speaker: bool,
    /// Whether the microphone can be kept from the call, and is.
    pub can_mute: bool,
    pub muted: bool,
}

/// The status as it goes over the bus.
pub type WireStatus = (bool, Vec<WireCall>, bool, bool, bool, bool);

impl Status {
    pub fn wire(&self) -> WireStatus {
        (
            self.modem,
            self.calls.iter().map(Call::wire).collect(),
            self.can_speak,
            self.speaker,
            self.can_mute,
            self.muted,
        )
    }

    pub fn of((modem, calls, can_speak, speaker, can_mute, muted): WireStatus) -> Self {
        Self {
            modem,
            calls: calls.into_iter().map(Call::of).collect(),
            can_speak,
            speaker,
            can_mute,
            muted,
        }
    }

    /// The call ringing here, if one is.
    pub fn ringing(&self) -> Option<&Call> {
        self.calls.iter().find(|call| call.state.rings())
    }

    /// The call under way, or the first other one.
    pub fn shown(&self) -> Option<&Call> {
        self.calls
            .iter()
            .find(|call| call.state == State::Active)
            .or_else(|| self.calls.first())
    }
}

/// The phone daemon, asked over the bus.
#[derive(Clone)]
pub struct Phone {
    connection: Connection,
}

impl PartialEq for Phone {
    fn eq(&self, other: &Self) -> bool {
        self.connection.unique_name() == other.connection.unique_name()
    }
}

impl Phone {
    /// The phone on the session bus, over one connection the process
    /// shares.
    ///
    /// # Errors
    /// When there is no session bus.
    pub async fn session() -> Result<Self, Error> {
        Ok(Self::on(&meridian_loop::bus::session().await?))
    }

    /// The phone on `connection`.
    pub fn on(connection: &Connection) -> Self {
        Self {
            connection: connection.clone(),
        }
    }

    async fn ask<T: DeserializeOwned + Type>(
        &self,
        method: &'static str,
        body: &(impl Serialize + DynamicType),
    ) -> Result<T, Error> {
        let calling = self
            .connection
            .call_method(Some(NAME), PATH, Some(INTERFACE), method, body);
        let reply = match select(pin!(calling), async_io::Timer::after(ANSWER_WAIT)).await {
            Either::Left((reply, _)) => reply?,
            Either::Right(_) => return Err(Error::TimedOut(method)),
        };
        let body = reply.body();
        body.deserialize().map_err(|_| Error::Reply {
            method,
            got: body.signature().to_string(),
        })
    }

    /// What the phone is now.
    ///
    /// # Errors
    /// When the daemon cannot be asked.
    pub async fn status(&self) -> Result<Status, Error> {
        let (status,): (WireStatus,) = self.ask("Status", &()).await?;
        Ok(Status::of(status))
    }

    /// Calls `number`: the call's id.
    ///
    /// # Errors
    /// When there is no modem or it does not call.
    pub async fn dial(&self, number: &str) -> Result<String, Error> {
        let (call,): (String,) = self.ask("Dial", &(number,)).await?;
        Ok(call)
    }

    /// # Errors
    /// When the daemon cannot be asked or the call is not there.
    pub async fn answer(&self, call: &str) -> Result<(), Error> {
        self.ask("Answer", &(call,)).await
    }

    /// Ends the call, or declines it while it rings.
    ///
    /// # Errors
    /// When the daemon cannot be asked or the call is not there.
    pub async fn hang_up(&self, call: &str) -> Result<(), Error> {
        self.ask("HangUp", &(call,)).await
    }

    /// Puts the call under way on hold, taking the one waiting, or takes
    /// the held one back when none is.
    ///
    /// # Errors
    /// When the daemon cannot be asked.
    pub async fn swap(&self) -> Result<(), Error> {
        self.ask("Swap", &()).await
    }

    /// Plays the tones of `keys` into the call.
    ///
    /// # Errors
    /// When the daemon cannot be asked or the call is not there.
    pub async fn tones(&self, call: &str, keys: &str) -> Result<(), Error> {
        self.ask("Tones", &(call, keys)).await
    }

    /// # Errors
    /// When the daemon cannot be asked.
    pub async fn set_speaker(&self, on: bool) -> Result<(), Error> {
        self.ask("SetSpeaker", &(on,)).await
    }

    /// # Errors
    /// When the daemon cannot be asked.
    pub async fn set_muted(&self, muted: bool) -> Result<(), Error> {
        self.ask("SetMuted", &(muted,)).await
    }

    /// Sends `text` to `number`: its id in the records, where it is kept as
    /// being sent, then as sent or as failed.
    ///
    /// # Errors
    /// When the daemon cannot be asked or cannot keep the text.
    pub async fn send(&self, number: &str, text: &str) -> Result<i64, Error> {
        let (id,): (i64,) = self.ask("Send", &(number, text)).await?;
        Ok(id)
    }

    /// Tells that the conversation with `number` is on screen, or none
    /// with an empty one, so that a text from it comes with no notification.
    /// It holds until the caller leaves the bus.
    ///
    /// # Errors
    /// When the daemon cannot be asked.
    pub async fn reading(&self, number: &str) -> Result<(), Error> {
        self.ask("Reading", &(number,)).await
    }

    /// The status each time it changes from now on.
    ///
    /// # Errors
    /// When the changes cannot be listened for.
    pub async fn follow(&self) -> Result<Changes, Error> {
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(NAME)?
            .path(PATH)?
            .interface(INTERFACE)?
            .member("Changed")?
            .build();
        let signals = MessageStream::for_match_rule(rule, &self.connection, None).await?;
        let bus = DBusProxy::builder(&self.connection)
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let owners = bus
            .receive_name_owner_changed_with_args(&[(0, NAME)])
            .await?;
        // None while the daemon is not running.
        let owner = bus
            .get_name_owner(BusName::try_from(NAME).map_err(zbus::Error::from)?)
            .await
            .ok();
        Ok(Changes {
            signals,
            owners,
            owner,
        })
    }

    /// The status as it is once followed, so that no change falls between
    /// a first reading and the following, then each change of it; none
    /// once the bus is gone, or when it cannot be followed, which is said
    /// in the log.
    pub fn statuses(self) -> impl Stream<Item = Status> {
        futures_util::stream::unfold((self, None::<Changes>), |(phone, changes)| async move {
            if let Some(mut changes) = changes {
                let status = changes.next().await?;
                return Some((status, (phone, Some(changes))));
            }
            let changes = phone
                .follow()
                .await
                .inspect_err(|error| tracing::warn!("the phone is not followed: {error}"))
                .ok()?;
            let status = phone
                .status()
                .await
                .inspect_err(|error| tracing::warn!("the phone does not answer: {error}"))
                .unwrap_or_default();
            Some((status, (phone, Some(changes))))
        })
    }
}

/// The phone's status as the daemon tells each change of it.
pub struct Changes {
    signals: MessageStream,
    owners: NameOwnerChangedStream,
    owner: Option<OwnedUniqueName>,
}

impl Changes {
    /// The status once it next changes; none once the bus is gone.
    pub async fn next(&mut self) -> Option<Status> {
        loop {
            match select(self.signals.next(), self.owners.next()).await {
                Either::Left((Some(Ok(message)), _)) => {
                    if let Some(status) = self.read(&message) {
                        return Some(status);
                    }
                }
                Either::Left((Some(Err(_)), _)) => {}
                Either::Right((Some(signal), _)) => {
                    self.owner = signal.args().ok().and_then(|args| {
                        args.new_owner.as_ref().map(|owner| owner.to_owned().into())
                    });
                }
                Either::Left((None, _)) | Either::Right((None, _)) => return None,
            }
        }
    }

    fn read(&self, message: &Message) -> Option<Status> {
        let header = message.header();
        if header.sender().map(zbus::names::UniqueName::as_str)
            != self.owner.as_ref().map(|owner| owner.as_str())
        {
            return None;
        }
        let (status,): (WireStatus,) = message.body().deserialize().ok()?;
        Some(Status::of(status))
    }
}

#[cfg(test)]
mod tests {
    use super::{Call, State, Status};

    #[test]
    fn a_status_goes_over_the_bus_and_back_unchanged() {
        let status = Status {
            modem: true,
            calls: vec![
                Call {
                    id: "/Call/1".to_owned(),
                    number: "+15550102030".to_owned(),
                    incoming: true,
                    state: State::Held,
                    began: 100,
                    answered: Some(104),
                },
                Call {
                    id: "/Call/2".to_owned(),
                    number: "5550100".to_owned(),
                    incoming: true,
                    state: State::Waiting,
                    began: 160,
                    answered: None,
                },
            ],
            can_speak: true,
            speaker: false,
            can_mute: true,
            muted: true,
        };
        assert_eq!(Status::of(status.wire()), status);
        assert_eq!(
            status.ringing().map(|call| call.id.as_str()),
            Some("/Call/2")
        );
        assert_eq!(status.shown().map(|call| call.id.as_str()), Some("/Call/1"));
        for state in 0..7 {
            assert_eq!(State::of(state).wire(), state);
        }
    }
}
