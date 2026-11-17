//! The keyring's side of the system prompter: a callback object the
//! prompter answers on, and the secret exchange that brings the password
//! back encrypted.

use std::{
    collections::HashMap,
    rc::{Rc, Weak},
};

use futures_channel::mpsc;
use futures_util::StreamExt;
use meridian_loop::bus::Outbox;
use zbus::{
    Connection, Message, Proxy,
    message::Flags,
    proxy::{CacheProperties, MethodFlags},
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value},
};

use crate::{
    exchange::Exchange,
    service::{ACCESS_DENIED, Answer, Call, Daemon, Other, Refusal, Return},
    sys::Locked,
};

const NAME: &str = "org.gnome.keyring.SystemPrompter";
const PATH: &str = "/org/gnome/keyring/Prompter";
const INTERFACE: &str = "org.gnome.keyring.internal.Prompter";
const INTROSPECTION: &str = r#"<interface name="org.gnome.keyring.internal.Prompter.Callback">
    <method name="PromptReady">
      <arg name="reply" type="s" direction="in"/><arg name="properties" type="a{sv}" direction="in"/>
      <arg name="exchange" type="s" direction="in"/>
    </method>
    <method name="PromptDone"/>
  </interface>"#;
const CALLBACK: &str = "org.gnome.keyring.internal.Prompter.Callback";
/// Only Meridian's prompter shows it: a third button, answered "other".
pub const OTHER_LABEL: &str = "meridian-other-label";

#[derive(Debug, thiserror::Error)]
pub enum PrompterError {
    #[error("no system prompter is running")]
    Missing,
    #[error("the system prompter failed: {0}")]
    Bus(#[from] zbus::Error),
    #[error("the system prompter stopped")]
    Stopped,
    #[error("the system prompter's answer did not decrypt")]
    Exchange,
}

/// What a prompt says, by the names of the prompter's protocol.
#[derive(Default)]
pub struct Text {
    pub title: String,
    pub message: String,
    pub description: String,
    pub warning: String,
    pub continue_label: String,
    pub cancel_label: String,
    pub choice_label: String,
    pub choice_chosen: bool,
    /// A new password: asked twice.
    pub new_password: bool,
    pub other_label: String,
}

impl Text {
    fn properties(&self) -> HashMap<&'static str, Value<'_>> {
        let mut properties = HashMap::new();
        for (name, value) in [
            ("title", &self.title),
            ("message", &self.message),
            ("description", &self.description),
            ("warning", &self.warning),
            ("continue-label", &self.continue_label),
            ("cancel-label", &self.cancel_label),
            ("choice-label", &self.choice_label),
            (OTHER_LABEL, &self.other_label),
        ] {
            properties.insert(name, Value::from(value.as_str()));
        }
        properties.insert("choice-chosen", Value::from(self.choice_chosen));
        properties.insert("password-new", Value::from(self.new_password));
        properties
    }
}

pub enum Reply {
    Yes {
        password: Option<Locked>,
        choice: bool,
    },
    No,
    Other,
}

enum Event {
    Ready {
        reply: String,
        properties: HashMap<String, OwnedValue>,
        exchange: String,
    },
    Done,
}

pub struct Prompter {
    bus: Connection,
    outbox: Outbox,
    daemon: Weak<Daemon>,
    prompter: String,
    path: String,
    exchange: Exchange,
    events: mpsc::UnboundedReceiver<Event>,
    stopped: bool,
}

impl Prompter {
    /// Asks the prompter for the screen, and waits until it gives it.
    pub async fn begin(daemon: &Rc<Daemon>, number: u64) -> Result<Self, PrompterError> {
        let bus = daemon.bus.clone();
        let owner = zbus::fdo::DBusProxy::builder(&bus)
            .cache_properties(CacheProperties::No)
            .build()
            .await?
            .get_name_owner(NAME.try_into().map_err(zbus::Error::from)?)
            .await
            .map_err(|_| PrompterError::Missing)?;
        let prompter = owner.to_string();
        let path = format!("/org/meridian/keyring/prompt/p{number}");
        let (sender, events) = mpsc::unbounded();
        let heard = prompter.clone();
        let answer = move |call: &Call<'_>| -> Answer {
            if call.sender != heard {
                return Err(Refusal::new(
                    ACCESS_DENIED,
                    "only the system prompter answers here".to_owned(),
                ));
            }
            let event = match call.member {
                "PromptReady" => {
                    let (reply, properties, exchange) =
                        call.args::<(String, HashMap<String, OwnedValue>, String)>()?;
                    Event::Ready {
                        reply,
                        properties,
                        exchange,
                    }
                }
                "PromptDone" => Event::Done,
                member => {
                    return Err(Refusal::new(
                        crate::service::UNKNOWN_METHOD,
                        format!("no method {member}"),
                    ));
                }
            };
            let _ = sender.unbounded_send(event);
            Ok(Return::empty())
        };
        daemon.put_object(
            &path,
            Other {
                interface: CALLBACK,
                introspection: INTROSPECTION,
                answer: Rc::new(answer),
            },
        );
        let mut this = Self {
            bus,
            outbox: daemon.outbox.clone(),
            daemon: Rc::downgrade(daemon),
            prompter,
            path,
            exchange: Exchange::new(),
            events,
            stopped: false,
        };
        this.call("BeginPrompting", &(this.object(),)).await?;
        match this.events.next().await {
            Some(Event::Ready { exchange, .. }) => {
                this.exchange
                    .receive(&exchange)
                    .map_err(|_| PrompterError::Exchange)?;
                Ok(this)
            }
            _ => Err(PrompterError::Stopped),
        }
    }

    fn object(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(self.path.as_str())
            .unwrap_or_else(|_| unreachable!("a valid object path"))
    }

    async fn call<B>(&self, method: &str, arguments: &B) -> Result<(), PrompterError>
    where
        B: serde::Serialize + DynamicType,
    {
        ask(&self.bus, &self.prompter, method, arguments).await?;
        Ok(())
    }

    /// Asks for a password.
    pub async fn password(&mut self, text: &Text) -> Result<Reply, PrompterError> {
        self.perform("password", text).await
    }

    /// Asks for a yes or no.
    pub async fn confirm(&mut self, text: &Text) -> Result<Reply, PrompterError> {
        self.perform("confirm", text).await
    }

    async fn perform(&mut self, kind: &str, text: &Text) -> Result<Reply, PrompterError> {
        let exchange = self
            .exchange
            .send(None)
            .map_err(|_| PrompterError::Exchange)?;
        self.call(
            "PerformPrompt",
            &(self.object(), kind, text.properties(), exchange),
        )
        .await?;
        let Some(Event::Ready {
            reply,
            properties,
            exchange,
        }) = self.events.next().await
        else {
            self.stopped = true;
            return Err(PrompterError::Stopped);
        };
        let choice = properties
            .get("choice-chosen")
            .and_then(|chosen| bool::try_from(chosen).ok())
            .unwrap_or(text.choice_chosen);
        Ok(match reply.as_str() {
            "yes" => Reply::Yes {
                password: self
                    .exchange
                    .receive(&exchange)
                    .map_err(|_| PrompterError::Exchange)?,
                choice,
            },
            "other" => Reply::Other,
            _ => Reply::No,
        })
    }

    /// What stops this prompting from elsewhere, while the prompts wait.
    pub fn stopper(&self) -> Stopper {
        Stopper {
            outbox: self.outbox.clone(),
            prompter: self.prompter.clone(),
            path: self.path.clone(),
        }
    }

    /// Lets the screen go; the prompter takes the card down.
    pub fn stop(&mut self) {
        if !self.stopped {
            self.stopped = true;
            self.stopper().stop();
        }
    }
}

impl Drop for Prompter {
    fn drop(&mut self) {
        self.stop();
        if let Some(daemon) = self.daemon.upgrade() {
            daemon.take_object(&self.path);
        }
    }
}

/// Stops a prompting; whatever waits on it hears it stopped.
pub struct Stopper {
    outbox: Outbox,
    prompter: String,
    path: String,
}

impl Stopper {
    /// Asks the prompter to stop, before anything the daemon sends after:
    /// a client told its prompt completed finds the card already going.
    pub fn stop(&self) {
        let Ok(path) = OwnedObjectPath::try_from(self.path.as_str()) else {
            return;
        };
        let message = Message::method_call(PATH, "StopPrompting")
            .and_then(|builder| builder.destination(self.prompter.as_str()))
            .and_then(|builder| builder.interface(INTERFACE))
            .and_then(|builder| builder.with_flags(Flags::NoAutoStart))
            .and_then(|builder| builder.with_flags(Flags::NoReplyExpected))
            .and_then(|builder| builder.build(&(path,)));
        match message {
            Ok(message) => self.outbox.send(message),
            Err(error) => tracing::warn!("cannot ask the prompter to stop: {error}"),
        }
    }
}

async fn ask<B>(bus: &Connection, prompter: &str, method: &str, arguments: &B) -> zbus::Result<()>
where
    B: serde::Serialize + DynamicType,
{
    let proxy: Proxy<'_> = zbus::proxy::Builder::new(bus)
        .destination(prompter)?
        .path(PATH)?
        .interface(INTERFACE)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    proxy
        .call_with_flags::<_, _, ()>(method, MethodFlags::NoAutoStart.into(), arguments)
        .await
        .map(drop)
}
