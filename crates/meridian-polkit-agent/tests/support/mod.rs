//! A client of the system prompter, as the keyring and pinentry are: a
//! callback object for the prompter to answer on, and its end of the
//! secret exchange.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]
#![allow(
    dead_code,
    reason = "each test binary uses its own part of the support code"
)]

use std::collections::HashMap;

use gio::{DBusCallFlags, prelude::*};
use glib::Variant;
use meridian_keyring::{exchange::Exchange, sys::Locked};
use meridian_testing::{Service, wait_until};

pub const PROMPTER: &str = "org.gnome.keyring.SystemPrompter";
const PATH: &str = "/org/gnome/keyring/Prompter";
const INTERFACE: &str = "org.gnome.keyring.internal.Prompter";
const CALLBACK: &str = r#"<node><interface name="org.gnome.keyring.internal.Prompter.Callback">
  <method name="PromptReady">
    <arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="s" direction="in"/>
  </method>
  <method name="PromptDone"/>
</interface></node>"#;
pub const CALLBACK_PATH: &str = "/org/example/prompt";

/// What the prompter answered: its reply, the properties it sent back,
/// and the password, decrypted.
pub struct Answer {
    pub reply: String,
    pub properties: HashMap<String, Variant>,
    pub password: Option<Locked>,
    pub text: String,
}

pub struct Asker {
    pub service: Service,
    exchange: Exchange,
    answers: usize,
}

impl Asker {
    pub fn start(address: &str, name: &str) -> Self {
        Self::answering(address, name, true)
    }

    /// A client whose callback turns down every `PromptReady`, as one
    /// that went wrong does.
    pub fn refusing(address: &str, name: &str) -> Self {
        Self::answering(address, name, false)
    }

    fn answering(address: &str, name: &str, takes: bool) -> Self {
        let service = Service::builder(name)
            .object(CALLBACK_PATH, CALLBACK, move |_| {
                if takes {
                    Ok(None)
                } else {
                    Err((
                        "org.freedesktop.DBus.Error.Failed".to_owned(),
                        "the client went wrong".to_owned(),
                    ))
                }
            })
            .start(address);
        Self {
            service,
            exchange: Exchange::new(),
            answers: 0,
        }
    }

    fn call(&self, method: &str, arguments: &Variant) -> Result<(), glib::Error> {
        self.service
            .connection()
            .call_sync(
                Some(PROMPTER),
                PATH,
                INTERFACE,
                method,
                Some(arguments),
                None,
                DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .map(|_| ())
    }

    fn path() -> glib::variant::ObjectPath {
        glib::variant::ObjectPath::try_from(CALLBACK_PATH).unwrap()
    }

    /// Asks for the card; it comes when the prompter says it is ready.
    pub fn begin(&self) {
        self.call("BeginPrompting", &(Self::path(),).to_variant())
            .unwrap();
    }

    pub fn readies(&self) -> usize {
        self.service.calls_to("PromptReady").len()
    }

    /// Waits for the prompter to be ready, taking in its key.
    pub fn wait_ready(&mut self) {
        let answer = self.wait_answer();
        assert_eq!(answer.reply, "");
    }

    pub fn perform(&self, kind: &str, properties: &[(&str, Variant)]) {
        let dict = glib::VariantDict::new(None);
        for (name, value) in properties {
            dict.insert_value(name, value);
        }
        let exchange = self.exchange.send(None).unwrap();
        self.call(
            "PerformPrompt",
            &Variant::tuple_from_iter([
                Self::path().to_variant(),
                kind.to_variant(),
                dict.end(),
                exchange.to_variant(),
            ]),
        )
        .unwrap();
    }

    /// The prompter's next `PromptReady`.
    pub fn wait_answer(&mut self) -> Answer {
        let index = self.answers;
        wait_until("the prompter's answer", || self.readies() > index);
        self.answers += 1;
        let call = self.service.calls_to("PromptReady").remove(index);
        let reply: String = call.parameters.child_value(0).get().unwrap();
        let properties: HashMap<String, Variant> = call.parameters.child_value(1).get().unwrap();
        let text: String = call.parameters.child_value(2).get().unwrap();
        let password = self.exchange.receive(&text).unwrap();
        Answer {
            reply,
            properties,
            password,
            text,
        }
    }

    pub fn stop(&self) {
        self.call("StopPrompting", &(Self::path(),).to_variant())
            .unwrap();
    }
}
