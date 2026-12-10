//! The session's Bluetooth pairing agent: what `BlueZ` asks while a device
//! pairs, a PIN or a passkey to type, one to compare or to type on the
//! device, or leave to pair or connect, asked on a question card whoever
//! started the pairing. Only `BlueZ` itself is answered.

use meridian_locale::tr;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use futures_util::StreamExt;
use meridian_loop::bus::{self, Outbox, Return};
use zbus::{Connection, Message, MessageStream, zvariant::OwnedObjectPath};

use crate::{
    Shell,
    question::{Answer, Asked, Question, Typed},
};

const SERVICE: &str = "org.bluez";
const PATH: &str = "/org/meridian/Shell/BluetoothAgent";
const AGENT_MANAGER: &str = "org.bluez.AgentManager1";
const DEVICE: &str = "org.bluez.Device1";
const INTROSPECTION: &str = r#"<node><interface name="org.bluez.Agent1">
  <method name="Release"/>
  <method name="RequestPinCode"><arg type="o" direction="in"/><arg type="s" direction="out"/></method>
  <method name="DisplayPinCode"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
  <method name="RequestPasskey"><arg type="o" direction="in"/><arg type="u" direction="out"/></method>
  <method name="DisplayPasskey">
    <arg type="o" direction="in"/><arg type="u" direction="in"/><arg type="q" direction="in"/>
  </method>
  <method name="RequestConfirmation"><arg type="o" direction="in"/><arg type="u" direction="in"/></method>
  <method name="RequestAuthorization"><arg type="o" direction="in"/></method>
  <method name="AuthorizeService"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
  <method name="Cancel"/>
</interface></node>"#;

enum Request {
    PinCode,
    Passkey,
    Show(String),
    Confirmation(u32),
    Authorization,
    Service,
}

enum Asking {
    Pending(Option<Message>),
    Shown(Asked, Option<Message>),
}

pub struct Pairing {
    shell: Rc<Shell>,
    bluez: RefCell<Option<String>>,
    asking: RefCell<Option<(u64, Asking)>>,
    generation: Cell<u64>,
    served: RefCell<Option<(Connection, Outbox)>>,
    tasks: RefCell<Vec<meridian_loop::Task>>,
}

impl Pairing {
    pub fn start(shell: &Rc<Shell>) -> Rc<Self> {
        let pairing = Rc::new(Self {
            shell: Rc::clone(shell),
            bluez: RefCell::default(),
            asking: RefCell::default(),
            generation: Cell::new(0),
            served: RefCell::default(),
            tasks: RefCell::default(),
        });
        let weak = Rc::downgrade(&pairing);
        let serving = meridian_loop::Task::start(async move {
            if let Err(error) = serve(weak).await {
                tracing::warn!("the Bluetooth agent is not there: {error}");
            }
        });
        pairing.tasks.borrow_mut().push(serving);
        pairing
    }

    fn reply(&self, call: &Message, answer: Result<Return, bus::Refusal>) {
        if let Some((_, outbox)) = &*self.served.borrow() {
            outbox.reply(call, answer);
        }
    }

    fn called(self: &Rc<Self>, call: Message) {
        if let Some(answer) = bus::standard(&call, PATH, INTROSPECTION) {
            self.reply(&call, answer);
            return;
        }
        let header = call.header();
        let caller = header.sender().map(|caller| caller.as_str().to_owned());
        if caller.is_none() || caller != *self.bluez.borrow() {
            self.reply(
                &call,
                Err((
                    bus::error::ACCESS_DENIED,
                    "only BlueZ asks the agent".to_owned(),
                )),
            );
            return;
        }
        let method = header
            .member()
            .map_or("", |member| member.as_str())
            .to_owned();
        drop(header);
        let device = || bus::body::<(OwnedObjectPath,)>(&call).map(|(device,)| device);
        let asked = match method.as_str() {
            "RequestPinCode" => device().map(|device| (Request::PinCode, device)),
            "DisplayPinCode" => bus::body::<(OwnedObjectPath, String)>(&call)
                .map(|(device, pin)| (Request::Show(pin), device)),
            "RequestPasskey" => device().map(|device| (Request::Passkey, device)),
            // Told again as each digit is typed on the device, while it is
            // shown already.
            "DisplayPasskey" => match bus::body::<(OwnedObjectPath, u32, u16)>(&call) {
                Some((device, passkey, 0)) => {
                    Some((Request::Show(format!("{passkey:06}")), device))
                }
                Some(_) => {
                    self.reply(&call, Ok(Return::empty()));
                    return;
                }
                None => None,
            },
            "RequestConfirmation" => bus::body::<(OwnedObjectPath, u32)>(&call)
                .map(|(device, passkey)| (Request::Confirmation(passkey), device)),
            "RequestAuthorization" => device().map(|device| (Request::Authorization, device)),
            "AuthorizeService" => bus::body::<(OwnedObjectPath, String)>(&call)
                .map(|(device, _)| (Request::Service, device)),
            "Cancel" | "Release" => {
                self.dismiss();
                self.reply(&call, Ok(Return::empty()));
                return;
            }
            _ => None,
        };
        match asked {
            Some((request, device)) => self.ask(request, device.to_string(), call),
            None => self.reply(
                &call,
                Err(("org.bluez.Error.Rejected", "not understood".to_owned())),
            ),
        }
    }

    fn ask(self: &Rc<Self>, request: Request, device: String, call: Message) {
        self.dismiss();
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        self.asking
            .replace(Some((generation, Asking::Pending(Some(call)))));
        let weak = Rc::downgrade(self);
        meridian_loop::spawn(async move {
            let Some(pairing) = weak.upgrade() else {
                return;
            };
            if pairing.generation.get() != generation {
                return;
            }
            let name = pairing.name(&device).await;
            let call = match pairing.asking.borrow_mut().as_mut() {
                Some((current, Asking::Pending(call))) if *current == generation => call.take(),
                _ => None,
            };
            let Some(call) = call else {
                return;
            };
            pairing.show(generation, &request, &name, call);
        });
    }

    async fn name(&self, device: &str) -> String {
        let connection = self
            .served
            .borrow()
            .as_ref()
            .map(|(connection, _)| connection.clone());
        let fallback = || device.rsplit('/').next().unwrap_or(device).to_owned();
        let Some(connection) = connection else {
            return fallback();
        };
        connection
            .call_method(
                Some(SERVICE),
                device,
                Some(bus::PROPERTIES),
                "Get",
                &(DEVICE, "Alias"),
            )
            .await
            .ok()
            .and_then(|reply| {
                reply
                    .body()
                    .deserialize::<(zbus::zvariant::OwnedValue,)>()
                    .ok()
            })
            .and_then(|(alias,)| String::try_from(alias).ok())
            .unwrap_or_else(fallback)
    }

    fn show(self: &Rc<Self>, generation: u64, request: &Request, name: &str, call: Message) {
        let question = question(request, name);
        if let Request::Show(_) = request {
            // Shown, not asked: BlueZ goes on at once.
            self.reply(&call, Ok(Return::empty()));
            self.asking.replace(Some((
                generation,
                Asking::Shown(question.ask(&self.shell.questions, |_| ()), None),
            )));
            return;
        }
        let is_passkey = matches!(request, Request::Passkey);
        let typed = question.typed != Typed::Nothing;
        let (answered, left) = (Rc::downgrade(self), Rc::downgrade(self));
        let asked = question.ask_or_leave(
            &self.shell.questions,
            move |entered| {
                let Some(pairing) = answered.upgrade() else {
                    return;
                };
                let Some(call) = pairing.waiting(generation) else {
                    return;
                };
                let text = typed.then(|| entered.as_str().to_owned());
                let answer = match (text, is_passkey) {
                    (Some(text), true) => match text.trim().parse::<u32>() {
                        Ok(passkey) => Ok(Return::with((passkey,))),
                        Err(_) => Err(("org.bluez.Error.Rejected", "not a passkey".to_owned())),
                    },
                    (Some(text), false) => Ok(Return::with((text.trim().to_owned(),))),
                    (None, _) => Ok(Return::empty()),
                };
                pairing.reply(&call, answer);
            },
            move || {
                let Some(pairing) = left.upgrade() else {
                    return;
                };
                if let Some(call) = pairing.waiting(generation) {
                    pairing.reply(
                        &call,
                        Err(("org.bluez.Error.Rejected", "left unanswered".to_owned())),
                    );
                }
            },
        );
        self.asking
            .replace(Some((generation, Asking::Shown(asked, Some(call)))));
    }

    fn waiting(&self, generation: u64) -> Option<Message> {
        match self.asking.borrow_mut().as_mut() {
            Some((current, Asking::Shown(_, call))) if *current == generation => call.take(),
            _ => None,
        }
    }

    fn dismiss(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        let Some((_, asking)) = self.asking.take() else {
            return;
        };
        let (asked, call) = match asking {
            Asking::Pending(call) => (None, call),
            Asking::Shown(asked, call) => (Some(asked), call),
        };
        if let Some(call) = call {
            self.reply(
                &call,
                Err(("org.bluez.Error.Canceled", "canceled".to_owned())),
            );
        }
        if let Some(asked) = asked {
            asked.dismiss();
        }
    }
}

async fn serve(pairing: std::rc::Weak<Pairing>) -> zbus::Result<()> {
    let connection = zbus::connection::Builder::system()?.build().await?;
    // Read from now on, so that no call made once the agent is registered
    // is missed.
    let mut calls = MessageStream::from(&connection);
    let mut owners = Box::pin(bus::owners(&connection, SERVICE).await?);
    let (outbox, sending) = Outbox::sending(&connection);
    let Some(kept) = pairing.upgrade() else {
        return Ok(());
    };
    kept.served.replace(Some((connection.clone(), outbox)));
    let weak = pairing.clone();
    let following = meridian_loop::Task::start(async move {
        while let Some(owner) = owners.next().await {
            let Some(pairing) = weak.upgrade() else {
                return;
            };
            let came = owner.is_some();
            pairing.bluez.replace(owner);
            if came {
                register(&connection).await;
            } else {
                pairing.dismiss();
            }
        }
    });
    kept.tasks
        .borrow_mut()
        .extend([meridian_loop::Task::start(sending), following]);
    drop(kept);
    while let Some(call) = calls.next().await {
        let Some(pairing) = pairing.upgrade() else {
            return Ok(());
        };
        if let Ok(call) = call
            && call.message_type() == zbus::message::Type::MethodCall
        {
            pairing.called(call);
        }
    }
    Ok(())
}

fn question(request: &Request, name: &str) -> Question {
    let device = [("device", name)];
    let (heading, body, answer, typed) = match request {
        Request::PinCode => (
            tr!("pair-with-device"; &device),
            tr!("type-the-pin-device-shows-or"; &device),
            tr!("pair"),
            Typed::Text,
        ),
        Request::Passkey => (
            tr!("pair-with-device"; &device),
            tr!("type-the-passkey-device-shows"; &device),
            tr!("pair"),
            Typed::Digits(6),
        ),
        Request::Show(code) => (
            tr!("pair-with-device"; &device),
            tr!("type-code-on-device-then-enter", code = code, device = name),
            tr!("done-2"),
            Typed::Nothing,
        ),
        Request::Confirmation(passkey) => (
            tr!("pair-with-device"; &device),
            tr!(
                "does-device-show-code",
                device = name,
                code = &format!("{passkey:06}")
            ),
            tr!("pair"),
            Typed::Nothing,
        ),
        Request::Authorization => (
            tr!("pair-with-device"; &device),
            tr!("device-asks-to-pair-with-this"; &device),
            tr!("pair"),
            Typed::Nothing,
        ),
        Request::Service => (
            tr!("connect-device"; &device),
            tr!("device-asks-to-connect-to-this"; &device),
            tr!("allow-2"),
            Typed::Nothing,
        ),
    };
    // Typing, or reading a code off this screen, Enter answers; a choice
    // to allow is made by clicking.
    let answer_by_default = typed != Typed::Nothing || matches!(request, Request::Show(_));
    Question {
        heading,
        body,
        answer,
        kind: Answer::Suggested,
        answer_by_default,
        typed,
    }
}

/// Registers the agent with `BlueZ` as the one asked by default, so that a
/// device asking to pair is answered here too.
async fn register(connection: &Connection) {
    let path = OwnedObjectPath::try_from(PATH).expect("an object path");
    let registered = async {
        connection
            .call_method(
                Some(SERVICE),
                "/org/bluez",
                Some(AGENT_MANAGER),
                "RegisterAgent",
                &(&path, "KeyboardDisplay"),
            )
            .await?;
        connection
            .call_method(
                Some(SERVICE),
                "/org/bluez",
                Some(AGENT_MANAGER),
                "RequestDefaultAgent",
                &(&path,),
            )
            .await
    };
    if let Err(error) = registered.await {
        tracing::warn!("BlueZ refused the agent: {error}");
    }
}
