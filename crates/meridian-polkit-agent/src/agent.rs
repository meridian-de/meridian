//! The session's authentication agent. polkitd hands it every request made
//! on behalf of a process in this login session; they are answered one
//! window at a time, in the order they came.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::Rc,
};

use gio::{BusType, DBusCallFlags, DBusConnection, DBusNodeInfo, RegistrationId, prelude::*};
use glib::{SourceId, Variant};

use crate::{
    authentication::{Authentication, Refusal},
    overlay::Asking,
    screen::{Asker, Screen},
};

const PATH: &str = "/org/meridian/PolicyKit1/AuthenticationAgent";
const INTERFACE: &str = "org.freedesktop.PolicyKit1.AuthenticationAgent";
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

type Identities = Vec<(String, HashMap<String, Variant>)>;

/// Why the agent is not taking polkit's requests.
#[derive(Debug, thiserror::Error)]
pub enum RegisterError {
    #[error("no system bus: {0}")]
    NoBus(#[source] glib::Error),
    #[error("cannot find the login session: {0}")]
    NoSession(#[source] glib::Error),
    #[error("cannot put the agent on the bus: {0}")]
    Export(#[source] glib::Error),
    #[error("cannot register with polkitd: {0}")]
    Refused(#[source] glib::Error),
}

pub struct Agent {
    shared: Rc<Shared>,
}

struct Shared {
    system: DBusConnection,
    screen: Rc<Screen>,
    asking: Asking,
    subject: Variant,
    registration: Cell<Option<RegistrationId>>,
    queue: RefCell<VecDeque<Rc<Authentication>>>,
    advance: Cell<Option<SourceId>>,
}

impl Agent {
    /// Tells polkitd to send this login session's requests here, to be
    /// asked on `asking`'s overlay.
    pub async fn register(screen: Rc<Screen>, asking: Asking) -> Result<Self, RegisterError> {
        let system = gio::bus_get_future(BusType::System)
            .await
            .map_err(RegisterError::NoBus)?;
        let session = login_session(&system)
            .await
            .map_err(RegisterError::NoSession)?;
        let subject = (
            "unix-session",
            HashMap::from([("session-id", session.to_variant())]),
        )
            .to_variant();
        let shared = Rc::new(Shared {
            system: system.clone(),
            screen: Rc::clone(&screen),
            asking,
            subject,
            registration: Cell::default(),
            queue: RefCell::default(),
            advance: Cell::default(),
        });
        let interface = DBusNodeInfo::for_xml(INTROSPECTION)
            .ok()
            .and_then(|node| node.lookup_interface(INTERFACE))
            .expect("the agent's interface is well formed");
        let weak = Rc::downgrade(&shared);
        let registration = system
            .register_object(PATH, &interface)
            .method_call(move |_, _, _, _, method, parameters, invocation| {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                match method {
                    "BeginAuthentication" => shared.begin(&parameters, invocation),
                    "CancelAuthentication" => {
                        if let Some((cookie,)) = parameters.get::<(String,)>() {
                            shared.withdraw(&cookie);
                        }
                        invocation.return_value(None);
                    }
                    _ => invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.UnknownMethod",
                        &format!("no method {method}"),
                    ),
                }
            })
            .build()
            .map_err(RegisterError::Export)?;
        shared.registration.set(Some(registration));
        let locale = std::env::var("LANG").unwrap_or_else(|_| "C".to_owned());
        system
            .call_future(
                Some(POLKIT),
                AUTHORITY_PATH,
                AUTHORITY,
                "RegisterAuthenticationAgent",
                Some(&Variant::tuple_from_iter([
                    shared.subject.clone(),
                    locale.to_variant(),
                    PATH.to_variant(),
                ])),
                None,
                DBusCallFlags::NONE,
                -1,
            )
            .await
            .map_err(RegisterError::Refused)?;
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
        let _ = shared.system.call_sync(
            Some(POLKIT),
            AUTHORITY_PATH,
            AUTHORITY,
            "UnregisterAuthenticationAgent",
            Some(&Variant::tuple_from_iter([
                shared.subject.clone(),
                PATH.to_variant(),
            ])),
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        );
        if let Some(registration) = shared.registration.take() {
            let _ = shared.system.unregister_object(registration);
        }
        // Whatever is still open is answered on the way out, and each answer
        // asks for the queue to move on; that is dropped after.
        let pending: Vec<_> = shared.queue.borrow_mut().drain(..).collect();
        for authentication in pending {
            authentication.refuse(&Refusal::EXITING);
        }
        // The answers only reach the bus once written, which the process
        // exiting would otherwise cut short.
        let _ = shared.system.flush_sync(gio::Cancellable::NONE);
        if let Some(advance) = shared.advance.take() {
            advance.remove();
        }
    }
}

impl Shared {
    fn begin(self: &Rc<Self>, parameters: &Variant, invocation: gio::DBusMethodInvocation) {
        let Some((_action, message, _icon, _details, cookie, identities)) = parameters.get::<(
            String,
            String,
            String,
            HashMap<String, String>,
            String,
            Identities,
        )>() else {
            invocation.return_dbus_error(
                "org.freedesktop.DBus.Error.InvalidArgs",
                &format!("BeginAuthentication does not take {}", parameters.type_()),
            );
            return;
        };
        // polkitd has already expanded groups into their members, so a user
        // is all there is to authenticate as.
        let users: Vec<u32> = identities
            .iter()
            .filter(|(kind, _)| kind == "unix-user")
            .filter_map(|(_, details)| details.get("uid")?.get())
            .collect();
        if users.is_empty() {
            invocation.return_dbus_error(
                "org.freedesktop.PolicyKit1.Error.Failed",
                "no user to authenticate as",
            );
            return;
        }
        let weak = Rc::downgrade(self);
        let authentication = Authentication::new(
            message,
            cookie,
            users,
            invocation,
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
        if let Some(advance) = self.advance.take() {
            self.advance.set(Some(advance));
            return;
        }
        let weak = Rc::downgrade(self);
        self.advance.set(Some(glib::idle_add_local_once(move || {
            if let Some(shared) = weak.upgrade() {
                shared.advance.set(None);
                shared.advance();
            }
        })));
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

async fn login_session(system: &DBusConnection) -> Result<String, glib::Error> {
    let reply = system
        .call_future(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "GetSession",
            Some(&("auto",).to_variant()),
            None,
            DBusCallFlags::NONE,
            -1,
        )
        .await?;
    let path = reply.child_value(0);
    let path = path.str().unwrap_or_default();
    let reply = system
        .call_future(
            Some("org.freedesktop.login1"),
            path,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&("org.freedesktop.login1.Session", "Id").to_variant()),
            None,
            DBusCallFlags::NONE,
            -1,
        )
        .await?;
    Ok(reply
        .child_value(0)
        .as_variant()
        .and_then(|id| id.get::<String>())
        .unwrap_or_default())
}
