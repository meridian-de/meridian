//! The keyring's side of the system prompter: a callback object the
//! prompter answers on, and the secret exchange that brings the password
//! back encrypted.

use std::collections::HashMap;

use futures_channel::mpsc;
use futures_util::StreamExt;
use gio::{DBusCallFlags, DBusConnection, DBusNodeInfo, RegistrationId, prelude::*};
use glib::{Variant, VariantDict};

use crate::{exchange::Exchange, sys::Locked};

const NAME: &str = "org.gnome.keyring.SystemPrompter";
const PATH: &str = "/org/gnome/keyring/Prompter";
const INTERFACE: &str = "org.gnome.keyring.internal.Prompter";
const INTROSPECTION: &str = r#"<node>
  <interface name="org.gnome.keyring.internal.Prompter.Callback">
    <method name="PromptReady">
      <arg name="reply" type="s" direction="in"/><arg name="properties" type="a{sv}" direction="in"/>
      <arg name="exchange" type="s" direction="in"/>
    </method>
    <method name="PromptDone"/>
  </interface>
</node>"#;
const CALLBACK: &str = "org.gnome.keyring.internal.Prompter.Callback";
/// Only Meridian's prompter shows it: a third button, answered "other".
pub const OTHER_LABEL: &str = "meridian-other-label";

#[derive(Debug, thiserror::Error)]
pub enum PrompterError {
    #[error("no system prompter is running")]
    Missing,
    #[error("the system prompter failed: {0}")]
    Bus(#[from] glib::Error),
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
    fn properties(&self) -> Variant {
        let properties = VariantDict::new(None);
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
            properties.insert_value(name, &value.to_variant());
        }
        properties.insert_value("choice-chosen", &self.choice_chosen.to_variant());
        properties.insert_value("password-new", &self.new_password.to_variant());
        properties.end()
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
        properties: HashMap<String, Variant>,
        exchange: String,
    },
    Done,
}

pub struct Prompter {
    bus: DBusConnection,
    prompter: String,
    path: String,
    registration: Option<RegistrationId>,
    exchange: Exchange,
    events: mpsc::UnboundedReceiver<Event>,
    stopped: bool,
}

impl Prompter {
    /// Asks the prompter for the screen, and waits until it gives it.
    pub async fn begin(bus: &DBusConnection, number: u64) -> Result<Self, PrompterError> {
        let owner = bus
            .call_future(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "GetNameOwner",
                Some(&(NAME,).to_variant()),
                None,
                DBusCallFlags::NONE,
                -1,
            )
            .await
            .map_err(|_| PrompterError::Missing)?;
        let prompter = owner.child_value(0).str().unwrap_or_default().to_owned();
        let path = format!("/org/meridian/keyring/prompt/p{number}");
        let (sender, events) = mpsc::unbounded();
        let interface = DBusNodeInfo::for_xml(INTROSPECTION)
            .ok()
            .and_then(|node| node.lookup_interface(CALLBACK))
            .expect("the callback interface is well formed");
        let heard = prompter.clone();
        let registration = bus
            .register_object(&path, &interface)
            .method_call(move |_, caller, _, _, method, parameters, invocation| {
                if caller != Some(heard.as_str()) {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.AccessDenied",
                        "only the system prompter answers here",
                    );
                    return;
                }
                let event = match method {
                    "PromptReady" => parameters
                        .get::<(String, HashMap<String, Variant>, String)>()
                        .map(|(reply, properties, exchange)| Event::Ready {
                            reply,
                            properties,
                            exchange,
                        }),
                    "PromptDone" => Some(Event::Done),
                    _ => None,
                };
                if let Some(event) = event {
                    let _ = sender.unbounded_send(event);
                }
                invocation.return_value(None);
            })
            .build()?;
        let mut this = Self {
            bus: bus.clone(),
            prompter,
            path,
            registration: Some(registration),
            exchange: Exchange::new(),
            events,
            stopped: false,
        };
        this.call("BeginPrompting", &(this.object(),).to_variant())
            .await?;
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

    fn object(&self) -> glib::variant::ObjectPath {
        glib::variant::ObjectPath::try_from(self.path.as_str()).expect("a valid object path")
    }

    async fn call(&self, method: &str, arguments: &Variant) -> Result<(), PrompterError> {
        self.bus
            .call_future(
                Some(&self.prompter),
                PATH,
                INTERFACE,
                method,
                Some(arguments),
                None,
                DBusCallFlags::NO_AUTO_START,
                -1,
            )
            .await?;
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
        let arguments = Variant::tuple_from_iter([
            self.object().to_variant(),
            kind.to_variant(),
            text.properties(),
            exchange.to_variant(),
        ]);
        self.call("PerformPrompt", &arguments).await?;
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
            .and_then(Variant::get::<bool>)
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
            bus: self.bus.clone(),
            prompter: self.prompter.clone(),
            path: self.path.clone(),
        }
    }

    /// Lets the screen go; the prompter takes the card down.
    pub fn stop(&mut self) {
        if !self.stopped {
            self.stopped = true;
            self.bus.call(
                Some(&self.prompter),
                PATH,
                INTERFACE,
                "StopPrompting",
                Some(&(self.object(),).to_variant()),
                None,
                DBusCallFlags::NO_AUTO_START,
                -1,
                gio::Cancellable::NONE,
                |_| {},
            );
        }
    }
}

impl Drop for Prompter {
    fn drop(&mut self) {
        self.stop();
        if let Some(registration) = self.registration.take() {
            let _ = self.bus.unregister_object(registration);
        }
    }
}

/// Stops a prompting; whatever waits on it hears it stopped.
pub struct Stopper {
    bus: DBusConnection,
    prompter: String,
    path: String,
}

impl Stopper {
    pub fn stop(&self) {
        let Ok(path) = glib::variant::ObjectPath::try_from(self.path.as_str()) else {
            return;
        };
        self.bus.call(
            Some(&self.prompter),
            PATH,
            INTERFACE,
            "StopPrompting",
            Some(&(path,).to_variant()),
            None,
            DBusCallFlags::NO_AUTO_START,
            -1,
            gio::Cancellable::NONE,
            |_| {},
        );
    }
}
