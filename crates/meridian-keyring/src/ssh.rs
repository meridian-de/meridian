//! The session's ssh agent: a proxy on `$XDG_RUNTIME_DIR/meridian/keyring/ssh`
//! in front of a private OpenSSH agent, which does all the key crypto. It
//! offers every key in `~/.ssh` with a `.pub` beside it, read from the
//! `.pub`. The first time ssh signs with one, ssh-add loads it into the
//! agent, its passphrase asked through the prompter, or taken from the
//! login keyring when the user chose to keep it there.
//!
//! Each ssh client is served on a thread of its own, plain blocking reads
//! and writes; what needs the user or the keyrings goes to the main loop.

use meridian_locale::tr;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::OsStr,
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            net::{UnixListener, UnixStream},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use futures_channel::mpsc::{UnboundedSender, unbounded};
use futures_util::{StreamExt, lock::Mutex};
use zeroize::Zeroizing;

use crate::{
    agent::{self, Identity},
    askpass, control,
    crypto::Sealed,
    keyring::{Attributes, Draft, Keyring},
    prompter::{Prompter, Reply, Stopper, Text},
    service::{Answer, Call, Daemon, LOGIN_ID, Other, Refusal, Return, reply_to},
    sys::Locked,
};

/// The schema of the passphrases kept in the login keyring.
pub const SCHEMA: &str = "org.meridian.keyring.SshKey";
const MAX_CLIENTS: usize = 64;
const MAX_KEYS: usize = 64;
const MAX_PUBLIC_KEY: u64 = 16 * 1024;
const AGENT_WITHIN: Duration = Duration::from_mins(5);

pub fn socket_path(runtime: &Path) -> PathBuf {
    runtime.join("meridian").join("keyring").join("ssh")
}

/// A key in `~/.ssh`: its private file, and what its `.pub` says.
#[derive(Debug, Clone)]
pub struct Key {
    pub path: PathBuf,
    pub identity: Identity,
}

impl Key {
    /// What the user knows it by: its comment, or else its file's name.
    pub fn name(&self) -> String {
        std::str::from_utf8(&self.identity.comment)
            .ok()
            .filter(|comment| !comment.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                self.path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_default()
    }
}

/// Every key in `directory` with a `.pub` beside it.
pub fn keys(directory: &Path) -> Vec<Key> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut keys: Vec<Key> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let public = entry.path();
            let private = PathBuf::from(public.to_str()?.strip_suffix(".pub")?);
            if !private.is_file() || entry.metadata().ok()?.len() > MAX_PUBLIC_KEY {
                return None;
            }
            let text = std::fs::read_to_string(&public).ok()?;
            Some(Key {
                identity: agent::parse_public_key(&text)?,
                path: private,
            })
        })
        .take(MAX_KEYS)
        .collect();
    keys.sort_by(|one, other| one.path.cmp(&other.path));
    keys
}

/// The keys the agent holds, asked over a connection of its own.
pub fn held(socket: &Path) -> Option<Vec<Identity>> {
    let mut agent = UnixStream::connect(socket).ok()?;
    agent.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let answer = exchange(&mut agent, &[agent::REQUEST_IDENTITIES]).ok()?;
    agent::parse_identities(&answer)
}

fn exchange(agent: &mut UnixStream, message: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
    agent::write_message(agent, message)?;
    agent::read_message(agent)?.ok_or_else(|| io::ErrorKind::UnexpectedEof.into())
}

fn allowed(stream: &UnixStream) -> bool {
    rustix::net::sockopt::socket_peercred(stream)
        .is_ok_and(|peer| peer.uid == rustix::process::getuid() || peer.uid.is_root())
}

fn admit(clients: &AtomicUsize, allowed: bool) -> bool {
    if !allowed {
        tracing::warn!("an ssh client of another user refused");
        return false;
    }
    let mut count = clients.load(Ordering::SeqCst);
    loop {
        if count >= MAX_CLIENTS {
            return false;
        }
        match clients.compare_exchange_weak(count, count + 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(current) => count = current,
        }
    }
}

enum Need {
    Agent(mpsc::SyncSender<bool>),
    Load(Vec<u8>, mpsc::SyncSender<()>),
}

#[derive(Clone)]
struct Proxy {
    agent: PathBuf,
    keys: PathBuf,
    needs: UnboundedSender<Need>,
    clients: Arc<AtomicUsize>,
}

impl Proxy {
    fn accept(&self, listener: &UnixListener) {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            if !admit(&self.clients, allowed(&stream)) {
                continue;
            }
            let proxy = self.clone();
            let spawned = thread::Builder::new()
                .name("ssh client".to_owned())
                .spawn(move || {
                    proxy.serve(stream);
                    proxy.clients.fetch_sub(1, Ordering::SeqCst);
                });
            if spawned.is_err() {
                self.clients.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }

    fn serve(&self, mut client: UnixStream) {
        let Some(mut agent) = self.connect() else {
            return;
        };
        while let Ok(Some(message)) = agent::read_message(&mut client) {
            let reply = match message[0] {
                agent::REQUEST_IDENTITIES => self.identities(&mut agent, &message),
                agent::SIGN_REQUEST => {
                    self.load_for(&mut agent, &message);
                    exchange(&mut agent, &message)
                }
                _ => exchange(&mut agent, &message),
            };
            let Ok(reply) = reply else {
                let _ = agent::write_message(&mut client, &[agent::FAILURE]);
                return;
            };
            if agent::write_message(&mut client, &reply).is_err() {
                return;
            }
        }
    }

    fn connect(&self) -> Option<UnixStream> {
        let agent = if let Ok(agent) = UnixStream::connect(&self.agent) {
            agent
        } else {
            let (done, started) = mpsc::sync_channel(1);
            self.needs.unbounded_send(Need::Agent(done)).ok()?;
            started.recv().ok().filter(|&started| started)?;
            UnixStream::connect(&self.agent).ok()?
        };
        agent.set_read_timeout(Some(AGENT_WITHIN)).ok()?;
        Some(agent)
    }

    fn identities(&self, agent: &mut UnixStream, message: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        let answer = exchange(agent, message)?;
        let Some(mut identities) = agent::parse_identities(&answer) else {
            return Ok(answer);
        };
        for key in keys(&self.keys) {
            if !identities
                .iter()
                .any(|identity| identity.blob == key.identity.blob)
            {
                identities.push(key.identity);
            }
        }
        Ok(Zeroizing::new(agent::identities_answer(&identities)))
    }

    fn load_for(&self, agent: &mut UnixStream, message: &[u8]) {
        let Some(blob) = agent::signing_key(message) else {
            return;
        };
        let held = exchange(agent, &[agent::REQUEST_IDENTITIES])
            .ok()
            .and_then(|answer| agent::parse_identities(&answer))
            .is_some_and(|identities| identities.iter().any(|identity| identity.blob == blob));
        if held || !keys(&self.keys).iter().any(|key| key.identity.blob == blob) {
            return;
        }
        let (done, loaded) = mpsc::sync_channel(1);
        if self
            .needs
            .unbounded_send(Need::Load(blob.to_vec(), done))
            .is_ok()
        {
            let _ = loaded.recv();
        }
    }
}

struct Load {
    pid: i32,
    key: Key,
    tried_kept: bool,
    gave_kept: bool,
    typed: Option<Locked>,
    keep: bool,
    prompter: Option<Prompter>,
    asking: Option<Stopper>,
}

/// What Settings shows of the ssh keys, on the daemon's connection.
pub const KEYRING_PATH: &str = "/org/meridian/Keyring";
pub const KEYRING: &str = "org.meridian.Keyring1";
const KEYRING_XML: &str = r#"<interface name="org.meridian.Keyring1">
  <method name="SshKeys"><arg type="a(ssb)" name="keys" direction="out"/></method>
  <method name="LockSshKey"><arg type="s" name="path" direction="in"/></method>
  <signal name="SshKeysChanged"/>
</interface>"#;

pub struct Ssh {
    daemon: Weak<Daemon>,
    agent_socket: PathBuf,
    askpass_socket: PathBuf,
    keys: PathBuf,
    agent: RefCell<Option<Child>>,
    load: RefCell<Option<Load>>,
    loading: Mutex<()>,
    _askpass: UnixListener,
}

impl Ssh {
    /// Serves ssh on the socket systemd `passed` in, or else at its place
    /// in `runtime`, with the keys in `keys`.
    pub fn start(
        daemon: &Rc<Daemon>,
        runtime: &Path,
        keys: PathBuf,
        passed: Option<OwnedFd>,
    ) -> io::Result<Rc<Self>> {
        let listener = match passed {
            Some(socket) => UnixListener::from(socket),
            None => control::bind(&socket_path(runtime))?,
        };
        let directory = runtime.join("meridian").join("keyring");
        let askpass_socket = directory.join("askpass");
        let askpass = control::bind(&askpass_socket)?;
        askpass.set_nonblocking(true)?;
        let accepting = askpass.try_clone()?;
        let agent_socket = directory.join("agent");
        export_keys(daemon, &keys, &agent_socket);
        let ssh = Rc::new(Self {
            daemon: Rc::downgrade(daemon),
            agent_socket: agent_socket.clone(),
            askpass_socket,
            keys: keys.clone(),
            agent: RefCell::default(),
            load: RefCell::default(),
            loading: Mutex::new(()),
            _askpass: askpass,
        });
        let weak = Rc::downgrade(&ssh);
        meridian_loop::readable(accepting.as_fd().try_clone_to_owned()?, move || {
            let Some(ssh) = weak.upgrade() else {
                return false;
            };
            while let Ok((stream, _)) = accepting.accept() {
                ssh.take_askpass(stream);
            }
            true
        })?
        .keep();
        let (needs, mut heard) = unbounded();
        let weak = Rc::downgrade(&ssh);
        meridian_loop::spawn(async move {
            while let Some(need) = heard.next().await {
                let Some(ssh) = weak.upgrade() else {
                    break;
                };
                meridian_loop::spawn(async move { ssh.meet(need).await });
            }
        });
        let proxy = Proxy {
            agent: agent_socket,
            keys,
            needs,
            clients: Arc::default(),
        };
        thread::Builder::new()
            .name("ssh".to_owned())
            .spawn(move || proxy.accept(&listener))?;
        Ok(ssh)
    }

    async fn meet(self: Rc<Self>, need: Need) {
        match need {
            Need::Agent(done) => {
                let _ = done.send(self.run_agent().await);
            }
            Need::Load(blob, done) => {
                self.load(&blob).await;
                let _ = done.send(());
            }
        }
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        meridian_loop::unblock_signals(&mut command);
        die_with_parent(&mut command);
        for name in ["LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"]
            .into_iter()
            .chain(meridian_watchdog::VARIABLES)
        {
            command.env_remove(name);
        }
        command
            .env("SSH_AUTH_SOCK", &self.agent_socket)
            .env("SSH_ASKPASS", askpass_program())
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(askpass::VARIABLE, &self.askpass_socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        command
    }

    async fn run_agent(&self) -> bool {
        if UnixStream::connect(&self.agent_socket).is_ok() {
            return true;
        }
        if let Some(mut agent) = self.agent.take() {
            end(&mut agent);
        }
        let _ = std::fs::remove_file(&self.agent_socket);
        let spawned = self
            .command("ssh-agent")
            .stderr(Stdio::null())
            .args([
                OsStr::new("-D"),
                OsStr::new("-a"),
                self.agent_socket.as_os_str(),
            ])
            .spawn();
        match spawned {
            Ok(agent) => {
                self.agent.replace(Some(agent));
            }
            Err(error) => {
                tracing::warn!("cannot start ssh-agent: {error}");
                return false;
            }
        }
        for _ in 0..100 {
            if UnixStream::connect(&self.agent_socket).is_ok() {
                return true;
            }
            meridian_loop::sleep(Duration::from_millis(20)).await;
        }
        tracing::warn!(
            "ssh-agent did not listen at {}",
            self.agent_socket.display()
        );
        false
    }

    async fn load(self: &Rc<Self>, blob: &[u8]) {
        let _turn = self.loading.lock().await;
        let (agent_socket, keys_dir, blob) =
            (self.agent_socket.clone(), self.keys.clone(), blob.to_vec());
        let Some(key) =
            meridian_loop::off_thread(move || key_to_load(&agent_socket, &keys_dir, &blob))
                .await
                .ok()
                .flatten()
        else {
            return;
        };
        let spawned = self
            .command("ssh-add")
            .stderr(Stdio::piped())
            .arg(&key.path)
            .spawn();
        let mut process = match spawned {
            Ok(process) => process,
            Err(error) => {
                tracing::warn!("cannot run ssh-add: {error}");
                return;
            }
        };
        let Ok(pid) = i32::try_from(process.id()) else {
            end(&mut process);
            return;
        };
        self.load.replace(Some(Load {
            pid,
            key,
            tried_kept: false,
            gave_kept: false,
            typed: None,
            keep: false,
            prompter: None,
            asking: None,
        }));
        let output = meridian_loop::off_thread(move || process.wait_with_output()).await;
        let Some(load) = self.load.take() else {
            return;
        };
        // Ended with a prompt still up, its askpass tired of waiting for
        // the user: the card must not stay, holding the screen.
        if let Some(asking) = &load.asking {
            asking.stop();
        }
        let output = match output {
            Ok(Ok(output)) => output,
            Ok(Err(error)) => {
                tracing::warn!("ssh-add did not end: {error}");
                return;
            }
            Err(_) => return,
        };
        if !output.status.success() {
            let errors = String::from_utf8_lossy(&output.stderr);
            tracing::info!("{} not loaded: {}", load.key.path.display(), errors.trim());
            return;
        }
        if let Some(daemon) = self.daemon.upgrade() {
            daemon
                .outbox
                .signal(KEYRING_PATH, KEYRING, "SshKeysChanged", &());
        }
        if load.keep
            && let Some(passphrase) = &load.typed
            && let Some(daemon) = self.daemon.upgrade()
        {
            keep_passphrase(&daemon, &load.key, passphrase);
        }
    }

    fn take_askpass(self: &Rc<Self>, mut stream: UnixStream) {
        let Ok(peer) = rustix::net::sockopt::socket_peercred(&stream) else {
            return;
        };
        let parent = parent_of(rustix::process::Pid::as_raw(Some(peer.pid)));
        let for_load = self
            .load
            .borrow()
            .as_ref()
            .is_some_and(|load| Some(load.pid) == parent);
        let for_agent = self
            .agent
            .borrow()
            .as_ref()
            .and_then(|agent| i32::try_from(agent.id()).ok())
            .is_some_and(|pid| Some(pid) == parent);
        if peer.uid != rustix::process::getuid() || !(for_load || for_agent) {
            tracing::warn!("an askpass not run by the daemon's ssh-add or agent");
            let _ = io::Write::write_all(&mut stream, &askpass::encode_answer(None));
            return;
        }
        let question = stream
            .set_nonblocking(false)
            .and_then(|()| stream.set_read_timeout(Some(Duration::from_secs(2))))
            .map_err(askpass::QuestionError::Read)
            .and_then(|()| askpass::read_question(&mut stream));
        let question = match question {
            Ok(question) => question,
            Err(error) => {
                tracing::warn!("an askpass request did not read: {error}");
                return;
            }
        };
        let ssh = Rc::clone(self);
        meridian_loop::spawn(async move {
            let answer = if for_load {
                ssh.passphrase(&question).await
            } else {
                confirm(&ssh.daemon, &question).await
            };
            let answer = askpass::encode_answer(answer.as_deref());
            let _ = io::Write::write_all(&mut stream, &answer);
        });
    }

    async fn passphrase(&self, question: &askpass::Question) -> Option<Locked> {
        let daemon = self.daemon.upgrade()?;
        let again = question.prompt.starts_with("Bad passphrase");
        let (pid, key, try_kept, gave_kept, prompter) = {
            let mut load = self.load.borrow_mut();
            let load = load.as_mut()?;
            let try_kept = !load.tried_kept;
            load.tried_kept = true;
            (
                load.pid,
                load.key.clone(),
                try_kept,
                load.gave_kept,
                load.prompter.take(),
            )
        };
        if try_kept && let Some(kept) = kept_passphrase(&daemon, &key) {
            if let Some(load) = self.load.borrow_mut().as_mut() {
                load.gave_kept = true;
            }
            return Some(kept);
        }
        let mut prompter = match prompter {
            Some(prompter) => prompter,
            None => match Prompter::begin(&daemon, daemon.fresh_number()).await {
                Ok(prompter) => prompter,
                Err(error) => {
                    tracing::warn!("cannot ask for the passphrase: {error}");
                    return None;
                }
            },
        };
        // The load may have ended, and another begun, while the prompter
        // was busy.
        self.load
            .borrow_mut()
            .as_mut()
            .filter(|load| load.pid == pid)?
            .asking = Some(prompter.stopper());
        let keepable = daemon.with_keyring(LOGIN_ID, Keyring::is_locked) == Some(false);
        let warning = match (again, gave_kept) {
            (true, true) => tr!("the-passphrase-kept-for-this-key"),
            (true, false) => tr!("that-passphrase-did-not-unlock-it"),
            (false, _) => String::new(),
        };
        let text = Text {
            title: tr!("unlock-ssh-key"),
            message: tr!("unlock-the-ssh-key-name", name = &key.name()),
            description: tr!("ssh-wants-to-use-this-key"),
            warning,
            continue_label: tr!("unlock"),
            choice_label: if keepable {
                tr!("remember-the-passphrase")
            } else {
                String::new()
            },
            ..Text::default()
        };
        let answer = match prompter.password(&text).await {
            Ok(Reply::Yes {
                password: Some(password),
                choice,
            }) => Some((password, choice && keepable)),
            _ => None,
        };
        let mut load = self.load.borrow_mut();
        let load = load.as_mut().filter(|load| load.pid == pid)?;
        load.asking = None;
        load.gave_kept = false;
        load.prompter = Some(prompter);
        if let Some((password, keep)) = &answer {
            load.typed = Some(Locked::from_slice(password));
            load.keep = *keep;
        }
        answer.map(|(password, _)| password)
    }
}

impl Drop for Ssh {
    fn drop(&mut self) {
        if let Some(mut agent) = self.agent.take() {
            end(&mut agent);
        }
        if let Some(daemon) = self.daemon.upgrade() {
            daemon.take_object(KEYRING_PATH);
        }
    }
}

#[expect(unsafe_code, reason = "pre_exec runs between fork and exec")]
fn die_with_parent(command: &mut Command) {
    // SAFETY: the closure makes one system call, which allocates nothing and
    // takes no lock, as is all a child may do before exec.
    unsafe {
        command.pre_exec(|| {
            let _ = rustix::process::set_parent_process_death_signal(Some(
                rustix::process::Signal::TERM,
            ));
            Ok(())
        });
    }
}

fn end(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn key_to_load(agent_socket: &Path, keys_dir: &Path, blob: &[u8]) -> Option<Key> {
    if held(agent_socket).is_some_and(|held| held.iter().any(|key| key.blob == blob)) {
        return None;
    }
    keys(keys_dir)
        .into_iter()
        .find(|key| key.identity.blob == blob)
}

fn list_keys(keys_dir: &Path, agent: &Path) -> Vec<(String, String, bool)> {
    let held = held(agent).unwrap_or_default();
    keys(keys_dir)
        .into_iter()
        .map(|key| {
            let loaded = held
                .iter()
                .any(|identity| identity.blob == key.identity.blob);
            (key.path.to_string_lossy().into_owned(), key.name(), loaded)
        })
        .collect()
}

fn spawn_lock_ssh_key(
    keys: PathBuf,
    agent: PathBuf,
    outbox: meridian_loop::bus::Outbox,
    message: zbus::Message,
    path: String,
) {
    meridian_loop::spawn(async move {
        let answer =
            match meridian_loop::off_thread(move || lock_key(&keys, &agent, Some(&path))).await {
                Ok(Ok(())) => {
                    outbox.signal(KEYRING_PATH, KEYRING, "SshKeysChanged", &());
                    Ok(Return::empty())
                }
                Ok(Err(error)) => Err(Refusal::new(
                    "org.freedesktop.DBus.Error.Failed",
                    error.to_string(),
                )),
                Err(_) => Err(Refusal::new(
                    "org.freedesktop.DBus.Error.Failed",
                    "could not lock ssh key".to_owned(),
                )),
            };
        reply_to(&outbox, &message, answer);
    });
}

fn spawn_list_ssh_keys(
    keys: PathBuf,
    agent: PathBuf,
    outbox: meridian_loop::bus::Outbox,
    message: zbus::Message,
) {
    meridian_loop::spawn(async move {
        let answer = match meridian_loop::off_thread(move || list_keys(&keys, &agent)).await {
            Ok(listed) => Ok(Return::with((listed,))),
            Err(_) => Err(Refusal::new(
                "org.freedesktop.DBus.Error.Failed",
                "could not list ssh keys".to_owned(),
            )),
        };
        reply_to(&outbox, &message, answer);
    });
}

fn export_keys(daemon: &Daemon, keys: &Path, agent: &Path) {
    let (keys, agent, outbox) = (keys.to_owned(), agent.to_owned(), daemon.outbox.clone());
    let answer = move |call: &Call<'_>| -> Answer {
        if !call.caller.is_session() {
            return Err(Refusal::new(
                crate::service::ACCESS_DENIED,
                "sandboxed applications cannot access org.meridian.Keyring1".to_owned(),
            ));
        }
        match call.member {
            "LockSshKey" => {
                let (path,) = call.args::<(String,)>()?;
                spawn_lock_ssh_key(
                    keys.clone(),
                    agent.clone(),
                    outbox.clone(),
                    call.message.clone(),
                    path,
                );
                Ok(Return::deferred())
            }
            "SshKeys" => {
                spawn_list_ssh_keys(
                    keys.clone(),
                    agent.clone(),
                    outbox.clone(),
                    call.message.clone(),
                );
                Ok(Return::deferred())
            }
            member => Err(Refusal::new(
                "org.freedesktop.DBus.Error.UnknownMethod",
                format!("no method {member}"),
            )),
        }
    };
    daemon.put_object(
        KEYRING_PATH,
        Other {
            interface: KEYRING,
            introspection: KEYRING_XML,
            answer: Rc::new(answer),
        },
    );
}

async fn confirm(daemon: &Weak<Daemon>, question: &askpass::Question) -> Option<Locked> {
    if question.kind == "none" {
        return Some(Locked::new(0));
    }
    let daemon = daemon.upgrade()?;
    let mut prompter = Prompter::begin(&daemon, daemon.fresh_number()).await.ok()?;
    let text = Text {
        title: tr!("use-ssh-key"),
        message: tr!("allow-use-of-an-ssh-key"),
        description: question.prompt.clone(),
        continue_label: tr!("allow"),
        cancel_label: tr!("deny"),
        ..Text::default()
    };
    let reply = prompter.confirm(&text).await;
    prompter.stop();
    matches!(reply, Ok(Reply::Yes { .. })).then(|| Locked::new(0))
}

fn attributes_of(key: &Key) -> Attributes {
    BTreeMap::from([
        ("xdg:schema".to_owned(), SCHEMA.to_owned()),
        (
            "fingerprint".to_owned(),
            agent::fingerprint(&key.identity.blob),
        ),
    ])
}

fn kept_passphrase(daemon: &Daemon, key: &Key) -> Option<Locked> {
    let attributes = attributes_of(key);
    daemon
        .with_keyring(LOGIN_ID, |keyring| {
            if keyring.is_locked() {
                return None;
            }
            let id = *keyring.search(&attributes).first()?;
            Some(keyring.item(id)?.secret.reveal())
        })
        .flatten()
}

fn keep_passphrase(daemon: &Rc<Daemon>, key: &Key, passphrase: &[u8]) {
    let draft = Draft {
        label: tr!("ssh-key-name", name = &key.name()),
        attributes: attributes_of(key),
        content_type: "text/plain".to_owned(),
        secret: Sealed::new(passphrase),
    };
    if let Err(error) = daemon.put_item(LOGIN_ID, draft, true) {
        tracing::warn!(
            "cannot keep the passphrase of {}: {error}",
            key.path.display()
        );
    }
}

#[derive(Debug, thiserror::Error)]
enum LockKeyError {
    #[error("LockSshKey takes the key's path")]
    NoPath,
    #[error("no key at {0}")]
    NoKey(String),
    #[error(transparent)]
    Agent(#[from] io::Error),
    #[error("the agent did not answer for {0}")]
    NoAnswer(String),
}

/// Has the agent at `agent` let go of the key at `path` in `keys`, so that
/// it is asked for again on its next use.
fn lock_key(keys: &Path, agent: &Path, path: Option<&str>) -> Result<(), LockKeyError> {
    let path = path.ok_or(LockKeyError::NoPath)?;
    let key = self::keys(keys)
        .into_iter()
        .find(|key| key.path.as_os_str() == path)
        .ok_or_else(|| LockKeyError::NoKey(path.to_owned()))?;
    let Ok(mut stream) = UnixStream::connect(agent) else {
        // No agent, nothing unlocked.
        return Ok(());
    };
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let answer = exchange(&mut stream, &agent::remove_identity(&key.identity.blob))?;
    // A key the agent does not hold is locked already.
    match answer.first() {
        Some(&agent::SUCCESS | &agent::FAILURE) => Ok(()),
        _ => Err(LockKeyError::NoAnswer(path.to_owned())),
    }
}

fn askpass_program() -> PathBuf {
    let program = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("meridian-keyring"));
    // An upgrade replaces the file under a running daemon.
    match program
        .to_str()
        .and_then(|path| path.strip_suffix(" (deleted)"))
    {
        Some(path) => PathBuf::from(path),
        None => program,
    }
}

fn parent_of(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name, in parentheses, may hold anything.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusing_others_leaves_room_for_the_user() {
        let clients = AtomicUsize::new(0);
        for _ in 0..3 {
            assert!(!admit(&clients, false));
        }
        assert!(admit(&clients, true));
        assert_eq!(clients.load(Ordering::SeqCst), 1);
        while admit(&clients, true) {}
        assert_eq!(clients.load(Ordering::SeqCst), MAX_CLIENTS);
        clients.fetch_sub(1, Ordering::SeqCst);
        assert!(admit(&clients, true));
    }

    #[test]
    fn a_process_has_its_parent() {
        assert_eq!(
            parent_of(rustix::process::getpid().as_raw_nonzero().get()),
            Some(rustix::process::getppid().map_or(0, |pid| pid.as_raw_nonzero().get()))
        );
        assert_eq!(parent_of(-1), None);
    }

    #[test]
    fn keys_are_those_with_a_private_half() {
        let directory = tempfile::tempdir().unwrap();
        let public = "ssh-ed25519 \
            AAAAC3NzaC1lZDI1NTE5AAAAIN3SvaipDwiyYTAcyWyXFhMzzwotumUSXZJ0Soc2BaIb me@host\n";
        for name in ["id_ed25519", "lonely", "broken"] {
            std::fs::write(directory.path().join(format!("{name}.pub")), public).unwrap();
        }
        std::fs::write(directory.path().join("broken.pub"), "nonsense").unwrap();
        std::fs::write(directory.path().join("id_ed25519"), "private").unwrap();
        std::fs::write(directory.path().join("broken"), "private").unwrap();
        let keys = keys(directory.path());
        assert_eq!(keys.len(), 1, "{keys:?}");
        assert_eq!(keys[0].path, directory.path().join("id_ed25519"));
        assert_eq!(keys[0].name(), "me@host");
    }
}
