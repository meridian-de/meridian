//! One meridian-lock a session: it owns its name on the session bus, and a
//! second start asks it over the bus to lock, waiting for the unlock, or
//! to stay as the daemon.

use zbus::fdo::{self, RequestNameFlags};

const NAME: &str = "org.meridian.Lock";
const PATH: &str = "/org/meridian/Lock";

/// What a start of meridian-lock asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    Lock,
    Daemon,
}

/// Why a request to the running `meridian-lock` instance failed.
#[derive(Debug, Clone, thiserror::Error)]
pub enum InstanceError {
    #[error("meridian-lock is already running")]
    AlreadyRunning,
    #[error("{0}")]
    Failed(String),
}

/// How a request went: the error the start that asked prints, when it failed.
pub type Answer = Result<(), InstanceError>;

/// A request of another start, answered once it is done.
pub struct Request {
    pub asked: Asked,
    pub answer: async_channel::Sender<Answer>,
}

/// What the session bus said of the name.
pub enum Served {
    /// This one owns it, and hears the requests of later starts.
    Owner(zbus::Connection),
    /// Another meridian-lock does.
    Running(zbus::Connection),
}

/// Hears requests at the lock's path and asks for its name, unless
/// another meridian-lock has it.
pub async fn serve(requests: async_channel::Sender<Request>) -> zbus::Result<Served> {
    let bus = meridian_loop::bus::session().await?;
    bus.object_server().at(PATH, Lock { requests }).await?;
    // Not queued, it owns the name or is told another does.
    match bus
        .request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into())
        .await
    {
        Ok(_) => Ok(Served::Owner(bus)),
        Err(zbus::Error::NameTaken) => Ok(Served::Running(bus)),
        Err(error) => Err(error),
    }
}

/// Asks the meridian-lock running for `asked`, until it is done.
pub async fn ask(bus: &zbus::Connection, asked: Asked) -> Answer {
    let method = match asked {
        Asked::Lock => "Lock",
        Asked::Daemon => "Daemon",
    };
    bus.call_method(Some(NAME), PATH, Some(NAME), method, &())
        .await
        .map(drop)
        .map_err(|error| match error {
            zbus::Error::MethodError(_, Some(message), _) => InstanceError::Failed(message),
            error => InstanceError::Failed(error.to_string()),
        })
}

struct Lock {
    requests: async_channel::Sender<Request>,
}

#[zbus::interface(name = "org.meridian.Lock")]
impl Lock {
    /// Locks the session, answering once it is unlocked.
    async fn lock(&self) -> fdo::Result<()> {
        self.ask(Asked::Lock).await
    }

    /// Stays running, locking when idle, before sleep and when the session
    /// manager asks.
    async fn daemon(&self) -> fdo::Result<()> {
        self.ask(Asked::Daemon).await
    }
}

impl Lock {
    async fn ask(&self, asked: Asked) -> fdo::Result<()> {
        let (answer, answered) = async_channel::bounded(1);
        let ended = || fdo::Error::Failed("meridian-lock ended".to_owned());
        self.requests
            .send(Request { asked, answer })
            .await
            .map_err(|_| ended())?;
        answered
            .recv()
            .await
            .map_err(|_| ended())?
            .map_err(|error| fdo::Error::Failed(error.to_string()))
    }
}
