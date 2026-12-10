//! Secret storage for Meridian toolkit apps.
//!
//! Switches automatically between `org.freedesktop.portal.Secret` (when
//! running inside a sandbox, for retrieving a per-app master secret over a
//! pipe) and `org.freedesktop.secrets` (for per-app secrets and named
//! key-value secrets scoped to the app's own `app_id`). All secret buffers
//! are returned in [`SecretBytes`], which wipes its memory on drop and
//! redacts its bytes in [`std::fmt::Debug`] output.
//!
//! ```
//! use meridian_toolkit::secrets::SecretBytes;
//!
//! let token = SecretBytes::new(b"s3cr3t".to_vec());
//! assert_eq!(token.as_bytes(), b"s3cr3t");
//! assert_eq!(format!("{token:?}"), "SecretBytes(<redacted, 6 bytes>)");
//! ```

use std::{
    collections::HashMap,
    fmt,
    fs::File,
    io::{self, Read},
    ops::Deref,
    os::fd::OwnedFd,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::{
    StreamExt,
    future::{Either, select},
};
use rustix::{
    event::{PollFd, PollFlags, Timespec},
    pipe::PipeFlags,
};
use zbus::{
    Connection,
    export::serde::{Serialize, de::DeserializeOwned},
    fdo::DBusProxy,
    zvariant::{self, DynamicType, ObjectPath, OwnedObjectPath, OwnedValue, Type, Value},
};
use zeroize::Zeroizing;

use crate::{
    error::ArcError,
    portal::{self, Answer, Options, PortalError},
};

const PORTAL_SECRET_IFACE: &str = "org.freedesktop.portal.Secret";

const SECRETS_BUS: &str = "org.freedesktop.secrets";
const SECRETS_PATH: &str = "/org/freedesktop/secrets";
const SERVICE_IFACE: &str = "org.freedesktop.Secret.Service";
const SESSION_IFACE: &str = "org.freedesktop.Secret.Session";
const COLLECTION_IFACE: &str = "org.freedesktop.Secret.Collection";
const ITEM_IFACE: &str = "org.freedesktop.Secret.Item";
const PROMPT_IFACE: &str = "org.freedesktop.Secret.Prompt";

const APP_SECRET_SCHEMA: &str = "org.meridian.AppSecret";
const APP_MASTER_KEY: &str = "app-secret";
/// Length in bytes of a newly generated per-app master secret on the
/// unsandboxed Secret Service route (matches `meridian-portal`'s Secret backend).
const GENERATED_SECRET_LEN: usize = 64;
/// Upper bound on secret bytes read from a portal pipe or Secret Service reply
/// so a misbehaving peer cannot allocate unbounded memory.
const MAX_SECRET_BYTES: usize = 64 * 1024;
const PIPE_POLL_STEP: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 200_000_000,
};
/// Maximum time to wait for EOF on the secret pipe after the portal reports success.
const POST_RESPONSE_PIPE_TIMEOUT: Duration = Duration::from_secs(5);

const PIPE_WAITING: u8 = 0;
const PIPE_DONE: u8 = 1;
const PIPE_ABORTED: u8 = 2;

/// A secret buffer wiped from memory when dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretBytes(Zeroizing<Vec<u8>>);

impl SecretBytes {
    /// Wraps `bytes` in a buffer that wipes its memory when dropped.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// The raw secret bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Deref for SecretBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl AsRef<[u8]> for SecretBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl From<Vec<u8>> for SecretBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self::new(bytes)
    }
}

impl PartialEq<[u8]> for SecretBytes {
    fn eq(&self, other: &[u8]) -> bool {
        self.as_bytes() == other
    }
}

impl PartialEq<&[u8]> for SecretBytes {
    fn eq(&self, other: &&[u8]) -> bool {
        self.as_bytes() == *other
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretBytes(<redacted, {} bytes>)", self.0.len())
    }
}

type EncodedSecret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

/// Why a secret operation failed.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum SecretError {
    #[error("session bus unavailable: {0}")]
    Bus(#[source] ArcError),
    #[error("secret service call failed: {0}")]
    Call(#[source] ArcError),
    #[error("secret unlock canceled by user")]
    Canceled,
    #[error("secret pipe I/O failed: {0}")]
    Io(#[source] Arc<io::Error>),
    #[error("{0}")]
    Failed(String),
}

/// Client for retrieving a per-app master secret and storing app-scoped
/// secrets in the desktop keyring.
#[derive(Clone)]
pub struct SecretStore {
    app_id: String,
    use_portal: bool,
    connection: Option<Connection>,
}

impl fmt::Debug for SecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretStore")
            .field("app_id", &self.app_id)
            .field("use_portal", &self.use_portal)
            .field("has_connection", &self.connection.is_some())
            .finish()
    }
}

impl SecretStore {
    /// Creates a store scoped to `app_id`, selecting the Secret portal when
    /// running inside a sandbox and `org.freedesktop.secrets` otherwise.
    #[must_use]
    pub fn new(app_id: impl Into<String>) -> Self {
        Self {
            app_id: app_id.into(),
            use_portal: crate::portal::sandboxed(),
            connection: None,
        }
    }

    /// Creates a store bound to an explicit D-Bus `connection` and backend
    /// selection (useful for tests against a private session bus).
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_connection(
        connection: Connection,
        app_id: impl Into<String>,
        use_portal: bool,
    ) -> Self {
        Self {
            app_id: app_id.into(),
            use_portal,
            connection: Some(connection),
        }
    }

    /// Retrieves (or creates on first call) a persistent random secret unique
    /// to this app. Uses `org.freedesktop.portal.Secret` inside a sandbox and
    /// `org.freedesktop.secrets` outside one.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError`] when the bus or keyring is unavailable, the
    /// user cancels unlock, or the returned secret is empty or oversized.
    pub async fn retrieve_app_secret(&self) -> Result<SecretBytes, SecretError> {
        let bus = self.bus().await?;
        if self.use_portal {
            retrieve_via_portal(&bus).await
        } else {
            retrieve_or_create_master(&bus, &self.app_id).await
        }
    }

    /// Stores `secret` under `key` scoped to this app's `app_id`, replacing
    /// any existing item with the same key.
    ///
    /// Talks directly to `org.freedesktop.secrets`; inside a sandbox without
    /// direct Secret Service access, derive a local encryption key from
    /// [`Self::retrieve_app_secret`] instead.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError`] if `secret` exceeds 64 KiB, the keyring cannot
    /// be unlocked, or the D-Bus call fails.
    pub async fn store(&self, key: &str, label: &str, secret: &[u8]) -> Result<(), SecretError> {
        if secret.len() > MAX_SECRET_BYTES {
            return Err(SecretError::Failed(format!(
                "secret is {} bytes (limit is {MAX_SECRET_BYTES} bytes)",
                secret.len()
            )));
        }
        let bus = self.bus().await?;
        with_session(&bus, |session| {
            let bus = bus.clone();
            let app_id = self.app_id.clone();
            async move { store_in_session(&bus, &session, &app_id, key, label, secret).await }
        })
        .await
    }

    /// Looks up the secret stored under `key` for this app via
    /// `org.freedesktop.secrets`; returns `Ok(None)` when no matching item
    /// exists.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError`] when the bus or keyring is unavailable, the
    /// user cancels unlock, or the stored secret exceeds 64 KiB.
    pub async fn lookup(&self, key: &str) -> Result<Option<SecretBytes>, SecretError> {
        let bus = self.bus().await?;
        with_session(&bus, |session| {
            let bus = bus.clone();
            let app_id = self.app_id.clone();
            async move { lookup_in_session(&bus, &session, &app_id, key).await }
        })
        .await
    }

    /// Deletes all secrets stored under `key` for this app via
    /// `org.freedesktop.secrets`, returning `true` if at least one item was
    /// removed.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError`] when the keyring cannot be unlocked or the
    /// D-Bus call fails.
    pub async fn delete(&self, key: &str) -> Result<bool, SecretError> {
        let bus = self.bus().await?;
        let collection = unlocked_default_collection(&bus).await?;
        let attributes = item_attributes(&self.app_id, key);
        let found: Vec<OwnedObjectPath> = call(
            &bus,
            &collection,
            COLLECTION_IFACE,
            "SearchItems",
            &(&attributes,),
        )
        .await?;
        if found.is_empty() {
            return Ok(false);
        }
        for item in &found {
            let prompt: OwnedObjectPath =
                call(&bus, item.as_str(), ITEM_IFACE, "Delete", &()).await?;
            if prompt.as_str() != "/" {
                run_prompt(&bus, prompt.as_str()).await?;
            }
        }
        Ok(true)
    }

    async fn bus(&self) -> Result<Connection, SecretError> {
        if let Some(connection) = &self.connection {
            return Ok(connection.clone());
        }
        meridian_loop::bus::session()
            .await
            .map_err(|error| SecretError::Bus(ArcError::new(error)))
    }
}

struct PipeSignalGuard(Arc<AtomicU8>);

impl PipeSignalGuard {
    fn mark(&self, state: u8) {
        self.0.store(state, Ordering::Release);
    }
}

impl Drop for PipeSignalGuard {
    fn drop(&mut self) {
        let _ = self.0.compare_exchange(
            PIPE_WAITING,
            PIPE_ABORTED,
            Ordering::AcqRel,
            Ordering::Relaxed,
        );
    }
}

async fn retrieve_via_portal(bus: &Connection) -> Result<SecretBytes, SecretError> {
    let (read_fd, write_fd) = rustix::pipe::pipe_with(PipeFlags::CLOEXEC)
        .map_err(|err| SecretError::Io(Arc::new(err.into())))?;
    let pipe_state = Arc::new(AtomicU8::new(PIPE_WAITING));
    let guard = PipeSignalGuard(Arc::clone(&pipe_state));
    let (tx, rx) = async_channel::bounded(1);
    // Drain concurrently while the portal handles RetrieveSecret so writes
    // larger than the kernel pipe buffer cannot deadlock before Response.
    meridian_loop::spawn_off_thread(move || {
        let _ = tx.send_blocking(read_pipe_bounded(read_fd, &pipe_state));
    });
    let outcome = portal::request_on(
        bus,
        PORTAL_SECRET_IFACE,
        "RetrieveSecret",
        Options::new(),
        false,
        move |_parent, options| (zvariant::OwnedFd::from(write_fd), options),
    )
    .await;
    let (answer, _) = match outcome {
        Ok(answer) => answer,
        Err(err) => {
            guard.mark(PIPE_ABORTED);
            return Err(map_portal_error(err));
        }
    };
    match answer {
        Answer::Done => {
            guard.mark(PIPE_DONE);
            let bytes = rx
                .recv()
                .await
                .map_err(|_| SecretError::Failed("secret reader stopped".to_owned()))??;
            if bytes.is_empty() {
                return Err(SecretError::Failed(
                    "portal returned empty secret".to_owned(),
                ));
            }
            Ok(bytes)
        }
        Answer::Declined => {
            guard.mark(PIPE_ABORTED);
            Err(SecretError::Canceled)
        }
    }
}

fn map_portal_error(err: PortalError) -> SecretError {
    match err {
        PortalError::Bus(err) => SecretError::Bus(err),
        PortalError::Unasked(err) => SecretError::Call(err),
        PortalError::Io(err) => SecretError::Io(err),
        PortalError::Lost => SecretError::Failed("secret portal closed".to_owned()),
        PortalError::Failed(detail) => {
            SecretError::Failed(format!("secret portal refused request ({detail})"))
        }
    }
}

fn read_pipe_bounded(read_fd: OwnedFd, state: &AtomicU8) -> Result<SecretBytes, SecretError> {
    let mut file = File::from(read_fd);
    let mut buf = Zeroizing::new(Vec::new());
    let mut chunk = Zeroizing::new([0_u8; 4096]);
    let mut done_since: Option<Instant> = None;
    loop {
        if !wait_pipe_readable(&file, state, &mut done_since)? {
            return Ok(SecretBytes(buf));
        }
        let read = match file.read(&mut chunk[..]) {
            Ok(0) => return Ok(SecretBytes(buf)),
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(SecretError::Io(Arc::new(err))),
        };
        let total = buf.len().saturating_add(read);
        if total > MAX_SECRET_BYTES {
            return Err(SecretError::Failed(format!(
                "portal secret exceeds {MAX_SECRET_BYTES} bytes (received at least {total} bytes)"
            )));
        }
        buf.extend_from_slice(&chunk[..read]);
    }
}

fn wait_pipe_readable(
    file: &File,
    state: &AtomicU8,
    done_since: &mut Option<Instant>,
) -> Result<bool, SecretError> {
    loop {
        let mut fds = [PollFd::new(file, PollFlags::IN)];
        match rustix::event::poll(&mut fds, Some(&PIPE_POLL_STEP)) {
            Ok(ready) if ready > 0 => return Ok(true),
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(err) => return Err(SecretError::Io(Arc::new(err.into()))),
        }
        match state.load(Ordering::Acquire) {
            PIPE_ABORTED => return Ok(false),
            PIPE_DONE => {
                let started = done_since.get_or_insert_with(Instant::now);
                if started.elapsed() >= POST_RESPONSE_PIPE_TIMEOUT {
                    return Err(SecretError::Failed(
                        "secret portal did not close pipe".to_owned(),
                    ));
                }
            }
            _ => {}
        }
    }
}

async fn retrieve_or_create_master(
    bus: &Connection,
    app_id: &str,
) -> Result<SecretBytes, SecretError> {
    with_session(bus, |session| async move {
        if let Some(existing) = lookup_in_session(bus, &session, app_id, APP_MASTER_KEY).await? {
            return Ok(existing);
        }
        let fresh = meridian_loop::off_thread(|| random_secret(GENERATED_SECRET_LEN))
            .await
            .map_err(|_| SecretError::Failed("random secret generator panicked".to_owned()))??;
        let label = format!("Application secret for {app_id}");
        store_in_session(bus, &session, app_id, APP_MASTER_KEY, &label, &fresh).await?;
        Ok(fresh)
    })
    .await
}

fn random_secret(len: usize) -> Result<SecretBytes, SecretError> {
    let mut bytes = Zeroizing::new(vec![0_u8; len]);
    let mut urandom = File::open("/dev/urandom").map_err(|err| SecretError::Io(Arc::new(err)))?;
    urandom
        .read_exact(&mut bytes)
        .map_err(|err| SecretError::Io(Arc::new(err)))?;
    Ok(SecretBytes(bytes))
}

struct SessionGuard {
    bus: Connection,
    path: Option<String>,
}

impl SessionGuard {
    async fn close(mut self) {
        if let Some(path) = self.path.take() {
            let _ = call::<()>(&self.bus, &path, SESSION_IFACE, "Close", &()).await;
        }
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let bus = self.bus.clone();
            self.bus
                .executor()
                .spawn(
                    async move {
                        let _ = call::<()>(&bus, &path, SESSION_IFACE, "Close", &()).await;
                    },
                    "close-secret-session",
                )
                .detach();
        }
    }
}

async fn with_session<R, F, Fut>(bus: &Connection, body: F) -> Result<R, SecretError>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<R, SecretError>>,
{
    let (_, session): (OwnedValue, OwnedObjectPath) = call(
        bus,
        SECRETS_PATH,
        SERVICE_IFACE,
        "OpenSession",
        &("plain", Value::from("")),
    )
    .await?;
    let session_path = session.as_str().to_owned();
    let guard = SessionGuard {
        bus: bus.clone(),
        path: Some(session_path.clone()),
    };
    let result = body(session_path).await;
    guard.close().await;
    result
}

fn item_attributes<'a>(app_id: &'a str, key: &'a str) -> HashMap<&'static str, &'a str> {
    HashMap::from([
        ("xdg:schema", APP_SECRET_SCHEMA),
        ("app_id", app_id),
        ("key", key),
    ])
}

async fn store_in_session(
    bus: &Connection,
    session: &str,
    app_id: &str,
    key: &str,
    label: &str,
    secret: &[u8],
) -> Result<(), SecretError> {
    let collection = unlocked_default_collection(bus).await?;
    let attributes = item_attributes(app_id, key);
    let properties = HashMap::from([
        (format!("{ITEM_IFACE}.Label"), Value::from(label)),
        (format!("{ITEM_IFACE}.Attributes"), Value::from(attributes)),
    ]);
    let encoded = (
        object_path(session)?,
        Vec::<u8>::new(),
        secret,
        "application/octet-stream",
    );
    let (_item, prompt): (OwnedObjectPath, OwnedObjectPath) = call(
        bus,
        &collection,
        COLLECTION_IFACE,
        "CreateItem",
        &(properties, encoded, true),
    )
    .await?;
    if prompt.as_str() != "/" {
        run_prompt(bus, prompt.as_str()).await?;
    }
    Ok(())
}

async fn lookup_in_session(
    bus: &Connection,
    session: &str,
    app_id: &str,
    key: &str,
) -> Result<Option<SecretBytes>, SecretError> {
    let collection = unlocked_default_collection(bus).await?;
    let attributes = item_attributes(app_id, key);
    let found: Vec<OwnedObjectPath> = call(
        bus,
        &collection,
        COLLECTION_IFACE,
        "SearchItems",
        &(&attributes,),
    )
    .await?;
    let Some(item) = found.first() else {
        return Ok(None);
    };
    let secrets: HashMap<OwnedObjectPath, EncodedSecret> = call(
        bus,
        SECRETS_PATH,
        SERVICE_IFACE,
        "GetSecrets",
        &(vec![item.as_ref()], object_path(session)?),
    )
    .await?;
    let mut matched: Option<SecretBytes> = None;
    for (path, (_, _, value, _)) in secrets {
        let secret = SecretBytes::new(value);
        if path == *item && matched.is_none() {
            matched = Some(secret);
        }
    }
    let Some(secret) = matched else {
        return Ok(None);
    };
    if secret.len() > MAX_SECRET_BYTES {
        return Err(SecretError::Failed(format!(
            "stored secret is {} bytes (limit is {MAX_SECRET_BYTES} bytes)",
            secret.len()
        )));
    }
    Ok(Some(secret))
}

async fn unlocked_default_collection(bus: &Connection) -> Result<String, SecretError> {
    let alias: OwnedObjectPath =
        call(bus, SECRETS_PATH, SERVICE_IFACE, "ReadAlias", &("default",)).await?;
    let collection = if alias.as_str() == "/" {
        let props = HashMap::from([(format!("{COLLECTION_IFACE}.Label"), Value::from("Login"))]);
        let (created, prompt): (OwnedObjectPath, OwnedObjectPath) = call(
            bus,
            SECRETS_PATH,
            SERVICE_IFACE,
            "CreateCollection",
            &(props, "default"),
        )
        .await?;
        if created.as_str() == "/" {
            if prompt.as_str() == "/" {
                return Err(SecretError::Failed(
                    "keyring refused to create default collection".to_owned(),
                ));
            }
            let result = run_prompt(bus, prompt.as_str()).await?;
            OwnedObjectPath::try_from(result)
                .ok()
                .map(|path| path.as_str().to_owned())
                .filter(|path| path != "/")
                .ok_or_else(|| SecretError::Failed("no default keyring created".to_owned()))?
        } else {
            created.as_str().to_owned()
        }
    } else {
        alias.as_str().to_owned()
    };
    let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = call(
        bus,
        SECRETS_PATH,
        SERVICE_IFACE,
        "Unlock",
        &(vec![object_path(&collection)?],),
    )
    .await?;
    if prompt.as_str() != "/" {
        run_prompt(bus, prompt.as_str()).await?;
    }
    Ok(collection)
}

async fn run_prompt(bus: &Connection, path: &str) -> Result<OwnedValue, SecretError> {
    let owner = DBusProxy::new(bus)
        .await
        .map_err(|error| SecretError::Bus(ArcError::new(error)))?
        .get_name_owner(SECRETS_BUS.try_into().expect("secret service name"))
        .await
        .map_err(|error| SecretError::Call(ArcError::new(zbus::Error::from(error))))?;
    let (_watch, gone_rx) = portal::watch_owner_gone(bus, owner.to_string());
    let completed = meridian_loop::bus::signals(
        bus,
        (Some(owner.as_str()), path, PROMPT_IFACE),
        Some("Completed"),
    )
    .await
    .map_err(|error| SecretError::Bus(ArcError::new(error)))?;
    call::<()>(bus, path, PROMPT_IFACE, "Prompt", &("",)).await?;
    let mut completed = std::pin::pin!(completed);
    let gone = std::pin::pin!(gone_rx.recv());
    let outcome = match select(completed.next(), gone).await {
        Either::Left((Some(signal), _)) => meridian_loop::bus::body::<(bool, OwnedValue)>(&signal),
        Either::Left((None, _)) | Either::Right(_) => None,
    };
    match outcome {
        Some((false, result)) => Ok(result),
        Some((true, _)) => Err(SecretError::Canceled),
        None => Err(SecretError::Failed(
            "secret prompt never completed".to_owned(),
        )),
    }
}

async fn call<R: DeserializeOwned + Type>(
    bus: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> Result<R, SecretError> {
    let reply = bus
        .call_method(Some(SECRETS_BUS), path, Some(interface), method, body)
        .await
        .map_err(|error| SecretError::Call(ArcError::new(error)))?;
    reply
        .body()
        .deserialize()
        .map_err(|error| SecretError::Call(ArcError::new(error)))
}

fn object_path(path: &str) -> Result<ObjectPath<'_>, SecretError> {
    ObjectPath::try_from(path)
        .map_err(|err| SecretError::Failed(format!("invalid D-Bus object path {path:?}: {err}")))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn read_pipe_bounded_returns_secret_and_rejects_oversized_payload() {
        let state = AtomicU8::new(PIPE_DONE);
        let (read_fd, write_fd) = rustix::pipe::pipe_with(PipeFlags::CLOEXEC).unwrap();
        let mut writer = File::from(write_fd);
        writer.write_all(b"top-secret-key").unwrap();
        drop(writer);
        let secret = read_pipe_bounded(read_fd, &state).unwrap();
        assert_eq!(&*secret, b"top-secret-key");

        let (read_fd, write_fd) = rustix::pipe::pipe_with(PipeFlags::CLOEXEC).unwrap();
        let big = vec![0xAB_u8; MAX_SECRET_BYTES + 16];
        let writer_thread = std::thread::spawn(move || {
            let mut writer = File::from(write_fd);
            let _ = writer.write_all(&big);
        });
        let err = read_pipe_bounded(read_fd, &state).unwrap_err();
        let _ = writer_thread.join();
        assert!(matches!(err, SecretError::Failed(_)));
    }

    #[test]
    fn object_path_rejects_malformed_paths() {
        assert!(object_path("/org/freedesktop/secrets/session/s1").is_ok());
        assert!(matches!(
            object_path("not-a-valid-path"),
            Err(SecretError::Failed(_))
        ));
    }

    #[test]
    fn random_secret_produces_requested_length() {
        let a = random_secret(64).unwrap();
        let b = random_secret(64).unwrap();
        assert_eq!(a.len(), 64);
        assert_ne!(&*a, &*b);
    }
}
