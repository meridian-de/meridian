//! The session's authentication agent. polkitd hands it every request made
//! on behalf of a process in this login session; they are answered one
//! window at a time, in the order they came.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    future::Future,
    pin::Pin,
    rc::Rc,
    task::Poll,
};

use futures_util::{Stream, StreamExt, stream};
use meridian_loop::bus::{self, Outbox, Return};
use zbus::{Connection, Message, MessageStream, zvariant::OwnedValue};

use crate::{
    authentication::{Authentication, Pending, Refusal},
    overlay::Asking,
    screen::{Asker, Screen},
};

const PATH: &str = "/org/meridian/PolicyKit1/AuthenticationAgent";
const INTROSPECTION: &str = r#"
<node>
  <interface name="org.freedesktop.PolicyKit1.AuthenticationAgent">
    <method name="BeginAuthentication">
      <arg name="action_id" type="s" direction="in"/>
      <arg name="message" type="s" direction="in"/>
      <arg name="icon_name" type="s" direction="in"/>
      <arg name="details" type="a{ss}" direction="in"/>
      <arg name="cookie" type="s" direction="in"/>
      <arg name="identities" type="a(sa{sv})" direction="in"/>
    </method>
    <method name="CancelAuthentication">
      <arg name="cookie" type="s" direction="in"/>
    </method>
  </interface>
</node>
"#;
const POLKIT: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTHORITY: &str = "org.freedesktop.PolicyKit1.Authority";

type Identities = Vec<(String, HashMap<String, OwnedValue>)>;
type Subject = (&'static str, HashMap<&'static str, OwnedValue>);

/// Why the agent is not taking polkit's requests.
#[derive(Debug, thiserror::Error)]
pub enum RegisterError {
    #[error("no system bus: {0}")]
    NoBus(#[source] zbus::Error),
    #[error("cannot find the login session: {0}")]
    NoSession(#[source] zbus::Error),
    #[error("cannot register with polkitd: {0}")]
    Refused(#[source] zbus::Error),
}

type Sending = Pin<Box<dyn Future<Output = ()>>>;

pub struct Agent {
    shared: Rc<Shared>,
}

struct Shared {
    system: Connection,
    outbox: Outbox,
    sending: Rc<RefCell<Option<Sending>>>,
    on_loop: RefCell<Option<meridian_loop::Task>>,
    answering: RefCell<Option<meridian_loop::Task>>,
    registering: RefCell<Option<meridian_loop::Task>>,
    screen: Rc<Screen>,
    asking: Asking,
    session: String,
    locale: String,
    polkitd: RefCell<Option<String>>,
    registered: RefCell<Option<String>>,
    queue: RefCell<VecDeque<Rc<Authentication>>>,
    advancing: Cell<bool>,
}

fn subject(session: &str) -> Subject {
    (
        "unix-session",
        HashMap::from([("session-id", bus::owned(session.to_owned()))]),
    )
}

impl Agent {
    /// Tells polkitd to send this login session's requests here, to be
    /// asked on `asking`'s overlay.
    pub async fn register(screen: Rc<Screen>, asking: Asking) -> Result<Self, RegisterError> {
        let system = zbus::connection::Builder::system()
            .map_err(RegisterError::NoBus)?
            .build()
            .await
            .map_err(RegisterError::NoBus)?;
        // Read from now on, so that no call made once the agent is
        // registered is missed.
        let calls = MessageStream::from(&system);
        let mut owners = Box::pin(
            bus::owners(&system, POLKIT)
                .await
                .map_err(RegisterError::NoBus)?,
        );
        let polkitd = owners.next().await.flatten();
        let session = login_session(&system)
            .await
            .map_err(RegisterError::NoSession)?;
        let locale = std::env::var("LANG").unwrap_or_else(|_| "C".to_owned());
        let (outbox, sending) = Outbox::sending(&system);
        let sending: Rc<RefCell<Option<Sending>>> = Rc::new(RefCell::new(Some(Box::pin(sending))));
        let on_loop = meridian_loop::Task::start({
            let sending = Rc::clone(&sending);
            std::future::poll_fn(move |context| match sending.borrow_mut().as_mut() {
                Some(sending) => sending.as_mut().poll(context),
                None => Poll::Ready(()),
            })
        });
        let shared = Rc::new(Shared {
            system: system.clone(),
            outbox,
            sending,
            on_loop: RefCell::new(Some(on_loop)),
            answering: RefCell::default(),
            registering: RefCell::default(),
            screen: Rc::clone(&screen),
            asking,
            session,
            locale,
            polkitd: RefCell::new(polkitd),
            registered: RefCell::default(),
            queue: RefCell::default(),
            advancing: Cell::new(false),
        });
        let reply = system
            .call_method(
                Some(POLKIT),
                AUTHORITY_PATH,
                Some(AUTHORITY),
                "RegisterAuthenticationAgent",
                &(subject(&shared.session), shared.locale.as_str(), PATH),
            )
            .await
            .map_err(RegisterError::Refused)?;
        if let Some(owner) = reply.header().sender() {
            let owner = owner.as_str().to_owned();
            shared.registered.replace(Some(owner.clone()));
            if shared.polkitd.borrow().is_none() {
                shared.polkitd.replace(Some(owner));
            }
        }
        let answering = meridian_loop::Task::start(answer(Rc::downgrade(&shared), calls, owners));
        shared.answering.replace(Some(answering));
        let weak = Rc::downgrade(&shared);
        screen.connect_release(move || {
            if let Some(shared) = weak.upgrade() {
                shared.schedule_advance();
            }
        });
        Ok(Self { shared })
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let shared = &self.shared;
        shared.registering.take();
        shared.answering.take();
        let unregister = Message::method_call(AUTHORITY_PATH, "UnregisterAuthenticationAgent")
            .and_then(|builder| builder.destination(POLKIT))
            .and_then(|builder| builder.interface(AUTHORITY))
            .and_then(|builder| builder.with_flags(zbus::message::Flags::NoReplyExpected))
            .and_then(|builder| builder.build(&(subject(&shared.session), PATH)));
        match unregister {
            Ok(unregister) => shared.outbox.send(unregister),
            Err(error) => tracing::warn!("cannot unregister from polkitd: {error}"),
        }
        // Whatever is still open is answered on the way out, and each answer
        // asks for the queue to move on; that is dropped after.
        let pending: Vec<_> = shared.queue.borrow_mut().drain(..).collect();
        for authentication in pending {
            authentication.refuse(&Refusal::EXITING);
        }
        // The answers only reach the bus once written, which the process
        // exiting would otherwise cut short.
        shared.outbox.close();
        shared.on_loop.take();
        let sending = shared.sending.take();
        if let Some(sending) = sending {
            zbus::block_on(sending);
        }
    }
}

async fn answer(
    shared: std::rc::Weak<Shared>,
    calls: MessageStream,
    owners: impl Stream<Item = Option<String>>,
) {
    enum Event {
        Call(zbus::Result<Message>),
        Owner(Option<String>),
    }
    let mut told = std::pin::pin!(stream::select(
        calls.map(Event::Call),
        owners.map(Event::Owner),
    ));
    while let Some(told) = told.next().await {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let call = match told {
            Event::Owner(owner) => {
                shared.owner_changed(owner);
                continue;
            }
            Event::Call(Ok(call)) => call,
            Event::Call(Err(_)) => continue,
        };
        if call.message_type() != zbus::message::Type::MethodCall {
            continue;
        }
        if let Some(answer) = bus::standard(&call, PATH, INTROSPECTION) {
            shared.outbox.reply(&call, answer);
            continue;
        }
        let member = call
            .header()
            .member()
            .map(|member| member.as_str().to_owned());
        let asked = matches!(
            member.as_deref(),
            Some("BeginAuthentication" | "CancelAuthentication")
        );
        // Anyone else could put up a password prompt that looks like
        // polkit's, or take polkit's back.
        if asked && !shared.is_polkitd(&call) {
            shared.outbox.reply(
                &call,
                Err((
                    bus::error::ACCESS_DENIED,
                    "only polkitd asks for authentication".to_owned(),
                )),
            );
            continue;
        }
        match member.as_deref() {
            Some("BeginAuthentication") => shared.begin(call),
            Some("CancelAuthentication") => {
                let answer = bus::args::<(String,)>(&call).map(|(cookie,)| {
                    shared.withdraw(&cookie);
                    Return::empty()
                });
                shared.outbox.reply(&call, answer);
            }
            _ => {}
        }
    }
}

impl Shared {
    fn owner_changed(self: &Rc<Self>, owner: Option<String>) {
        let previous = self.polkitd.replace(owner.clone());
        if previous == owner {
            return;
        }
        self.registering.take();
        let Some(owner) = owner else {
            self.registered.replace(None);
            self.cancel_all();
            return;
        };
        if previous.is_some() {
            self.cancel_all();
        }
        if self.registered.borrow().as_deref() == Some(owner.as_str()) {
            return;
        }
        self.registered.replace(None);
        self.register_with(owner);
    }

    fn cancel_all(&self) {
        let pending: Vec<_> = self.queue.borrow_mut().drain(..).collect();
        for authentication in pending {
            authentication.refuse(&Refusal::WITHDRAWN);
        }
        self.screen.release(Asker::Polkit);
    }

    fn register_with(self: &Rc<Self>, owner: String) {
        let weak = Rc::downgrade(self);
        let system = self.system.clone();
        let session = self.session.clone();
        let locale = self.locale.clone();
        let task = meridian_loop::Task::start(async move {
            let registered = system
                .call_method(
                    Some(owner.as_str()),
                    AUTHORITY_PATH,
                    Some(AUTHORITY),
                    "RegisterAuthenticationAgent",
                    &(subject(&session), locale.as_str(), PATH),
                )
                .await;
            let Some(shared) = weak.upgrade() else {
                return;
            };
            match registered {
                Ok(_) => {
                    if shared.polkitd.borrow().as_deref() == Some(owner.as_str()) {
                        shared.registered.replace(Some(owner));
                    }
                }
                Err(error) => {
                    tracing::warn!("cannot re-register with polkitd: {error}");
                }
            }
        });
        self.registering.replace(Some(task));
    }

    fn is_polkitd(&self, call: &Message) -> bool {
        let header = call.header();
        let sender = header.sender().map(zbus::names::UniqueName::as_str);
        sender.is_some() && sender == self.polkitd.borrow().as_deref()
    }

    fn begin(self: &Rc<Self>, call: Message) {
        type Arguments = (
            String,
            String,
            String,
            HashMap<String, String>,
            String,
            Identities,
        );
        let (action, message, _icon, details, cookie, identities) =
            match bus::args::<Arguments>(&call) {
                Ok(arguments) => arguments,
                Err(refused) => {
                    self.outbox.reply(&call, Err(refused));
                    return;
                }
            };
        // polkitd has already expanded groups into their members, so a user
        // is all there is to authenticate as.
        let users: Vec<u32> = identities
            .iter()
            .filter(|(kind, _)| kind == "unix-user")
            .filter_map(|(_, details)| bus::get::<u32>(details, "uid"))
            .collect();
        if users.is_empty() {
            self.outbox.reply(
                &call,
                Err((
                    "org.freedesktop.PolicyKit1.Error.Failed",
                    "no user to authenticate as".to_owned(),
                )),
            );
            return;
        }
        let weak = Rc::downgrade(self);
        let authentication = Authentication::new(
            crate::authentication::Request {
                action,
                message,
                details,
                cookie,
                users,
            },
            Pending {
                call,
                outbox: self.outbox.clone(),
            },
            self.asking.clone(),
            move || {
                if let Some(shared) = weak.upgrade() {
                    shared.schedule_advance();
                }
            },
        );
        self.queue.borrow_mut().push_back(authentication);
        self.schedule_advance();
    }

    fn withdraw(&self, cookie: &str) {
        let withdrawn = self
            .queue
            .borrow()
            .iter()
            .find(|authentication| authentication.cookie() == cookie)
            .cloned();
        if let Some(authentication) = withdrawn {
            authentication.refuse(&Refusal::WITHDRAWN);
        }
    }

    /// An authentication reports it is done from inside its own callbacks,
    /// so it is only let go of once they have returned.
    fn schedule_advance(self: &Rc<Self>) {
        if self.advancing.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        meridian_loop::idle(move || {
            if let Some(shared) = weak.upgrade() {
                shared.advancing.set(false);
                shared.advance();
            }
        });
    }

    fn advance(&self) {
        let (next, empty) = {
            let mut queue = self.queue.borrow_mut();
            queue.retain(|authentication| !authentication.is_done());
            (
                queue.front().filter(|first| !first.is_begun()).cloned(),
                queue.is_empty(),
            )
        };
        if empty {
            self.screen.release(Asker::Polkit);
        } else if let Some(next) = next
            && self.screen.take(Asker::Polkit)
        {
            next.begin();
        }
    }
}

async fn login_session(system: &Connection) -> zbus::Result<String> {
    const LOGIND: &str = "org.freedesktop.login1";
    let path: zbus::zvariant::OwnedObjectPath = system
        .call_method(
            Some(LOGIND),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "GetSession",
            &("auto",),
        )
        .await?
        .body()
        .deserialize()?;
    let id: OwnedValue = system
        .call_method(
            Some(LOGIND),
            path.as_str(),
            Some(bus::PROPERTIES),
            "Get",
            &("org.freedesktop.login1.Session", "Id"),
        )
        .await?
        .body()
        .deserialize()?;
    Ok(String::try_from(id).unwrap_or_default())
}
