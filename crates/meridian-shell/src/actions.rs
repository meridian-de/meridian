//! The shell on the session bus, at `org.meridian.Shell`: the actions the
//! compositor and the other parts of the session call, over the
//! `org.gtk.Actions` interface, and the objects others read there.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

use futures_util::StreamExt;
use meridian_loop::bus::{self, Outbox, Refusal, Return};
use zbus::{
    Connection, MessageStream,
    fdo::{DBusProxy, RequestNameFlags, RequestNameReply},
    message::{Message, Type},
    zvariant::OwnedValue,
};

pub const NAME: &str = "org.meridian.Shell";
const PATH: &str = "/org/meridian/Shell";
const INTROSPECTION: &str = r#"<node><interface name="org.gtk.Actions">
  <method name="Activate">
    <arg type="s" direction="in"/><arg type="av" direction="in"/>
    <arg type="a{sv}" direction="in"/>
  </method>
</interface></node>"#;

/// Why the shell cannot take its name.
#[derive(Debug, thiserror::Error)]
pub enum TakeError {
    #[error("no session bus: {0}")]
    Bus(#[from] zbus::Error),
    #[error("another shell runs as {NAME}")]
    Taken,
}

type Activate = Rc<dyn Fn(Option<OwnedValue>)>;
type Answering = Rc<dyn Fn(&Actions, Message)>;

struct Action {
    parameter: Option<&'static str>,
    enabled: bool,
    activate: Activate,
}

/// The shell's actions and the objects served beside them, for as long as
/// the shell runs.
#[derive(Clone)]
pub struct Actions(Rc<Shared>);

struct Shared {
    connection: Connection,
    outbox: Outbox,
    actions: RefCell<HashMap<String, Action>>,
    objects: RefCell<HashMap<&'static str, (&'static str, Answering)>>,
    answering: RefCell<Option<meridian_loop::Task>>,
}

impl Actions {
    /// Takes the shell's name on the session bus and answers what is
    /// called on it from now on.
    ///
    /// # Errors
    ///
    /// The bus cannot be reached, or another shell has the name.
    pub async fn take() -> Result<Self, TakeError> {
        let connection = bus::session().await?;
        // Read from now on, so that no call made once the name is taken is
        // missed.
        let calls = MessageStream::from(&connection);
        let names = DBusProxy::new(&connection).await?;
        let owned = names
            .request_name(
                NAME.try_into().expect("the shell's name"),
                RequestNameFlags::DoNotQueue.into(),
            )
            .await
            .map_err(zbus::Error::from)?;
        if owned != RequestNameReply::PrimaryOwner {
            return Err(TakeError::Taken);
        }
        let actions = Self(Rc::new(Shared {
            outbox: Outbox::new(&connection),
            connection,
            actions: RefCell::default(),
            objects: RefCell::default(),
            answering: RefCell::default(),
        }));
        let answering = meridian_loop::Task::start(answer(Rc::downgrade(&actions.0), calls));
        actions.0.answering.replace(Some(answering));
        Ok(actions)
    }

    /// Adds the action `name`, which runs `activate` with the value of
    /// `parameter`'s signature it is called with, if it takes one.
    pub fn add(
        &self,
        name: &str,
        parameter: Option<&'static str>,
        activate: impl Fn(Option<OwnedValue>) + 'static,
    ) {
        self.0.actions.borrow_mut().insert(
            name.to_owned(),
            Action {
                parameter,
                enabled: true,
                activate: Rc::new(activate),
            },
        );
    }

    pub fn remove(&self, name: &str) {
        self.0.actions.borrow_mut().remove(name);
    }

    /// Whether `name` does anything when called.
    pub fn set_enabled(&self, name: &str, enabled: bool) {
        if let Some(action) = self.0.actions.borrow_mut().get_mut(name) {
            action.enabled = enabled;
        }
    }

    /// Runs the action `name`, as a call over the bus would.
    pub fn activate(&self, name: &str, parameter: Option<OwnedValue>) {
        let activate = {
            let actions = self.0.actions.borrow();
            let Some(action) = actions.get(name).filter(|action| action.enabled) else {
                return;
            };
            Rc::clone(&action.activate)
        };
        activate(parameter);
    }

    /// Serves an object at `path`, described by `introspection`: `answer`
    /// takes each call of its own methods and replies to it through
    /// [`Actions::reply`].
    pub fn serve(
        &self,
        path: &'static str,
        introspection: &'static str,
        answer: impl Fn(&Self, Message) + 'static,
    ) {
        self.0
            .objects
            .borrow_mut()
            .insert(path, (introspection, Rc::new(answer)));
    }

    pub fn reply(&self, call: &Message, answer: Result<Return, Refusal>) {
        self.0.outbox.reply(call, answer);
    }

    pub fn signal(&self, path: &str, interface: &str, member: &str) {
        self.0.outbox.signal(path, interface, member, &());
    }

    pub fn connection(&self) -> &Connection {
        &self.0.connection
    }

    fn call_action(&self, call: &Message) -> Result<Return, Refusal> {
        let (name, mut values, _) =
            bus::args::<(String, Vec<OwnedValue>, HashMap<String, OwnedValue>)>(call)?;
        let parameter = {
            let actions = self.0.actions.borrow();
            let action = actions
                .get(&name)
                .ok_or_else(|| (bus::error::INVALID_ARGS, format!("no action {name}")))?;
            match (action.parameter, values.len()) {
                (None, 0) => None,
                (Some(signature), 1) if values[0].value_signature() == signature => values.pop(),
                _ => {
                    return Err((
                        bus::error::INVALID_ARGS,
                        format!("{name} takes {}", action.parameter.unwrap_or("nothing")),
                    ));
                }
            }
        };
        self.activate(&name, parameter);
        Ok(Return::empty())
    }
}

async fn answer(shared: Weak<Shared>, mut calls: MessageStream) {
    while let Some(call) = calls.next().await {
        let Ok(call) = call else {
            continue;
        };
        if call.message_type() != Type::MethodCall {
            continue;
        }
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let actions = Actions(shared);
        let path = call.header().path().map(ToString::to_string);
        let object = path.as_deref().and_then(|path| {
            let objects = actions.0.objects.borrow();
            objects
                .get_key_value(path)
                .map(|(&path, (introspection, answer))| (path, *introspection, Rc::clone(answer)))
        });
        if let Some((path, introspection, answer)) = object {
            match bus::standard(&call, path, introspection) {
                Some(answered) => actions.reply(&call, answered),
                None => answer(&actions, call),
            }
        } else {
            let answered = bus::standard(&call, PATH, INTROSPECTION)
                .unwrap_or_else(|| actions.call_action(&call));
            actions.reply(&call, answered);
        }
    }
}
