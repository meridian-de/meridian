//! The PIN that unlocks a session's lock screen. mdm keeps it hashed, for
//! each person in a file only root reads, and checks it over its socket
//! for the uid the kernel says the caller runs as, never another's. After
//! [`TRIES`] wrong ones in a row only the password unlocks, until the
//! password resets the count. Setting, changing or removing it takes the
//! password, which PAM checks in a child of mdm's that ends at once.

#![expect(unsafe_code, reason = "the caller's credentials come from getsockopt")]

use std::{
    collections::HashMap,
    fs,
    io::{self, BufReader, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::{Arc, Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{greeter::Conversation, pam::Pam, protocol};

/// Where mdm listens for PIN requests.
pub const SOCKET: &str = "/run/meridian-dm/pin";
/// Where to find the socket instead, for tests.
pub const SOCKET_VARIABLE: &str = "MERIDIAN_DM_PIN_SOCKET";
/// Wrong PINs in a row before only the password unlocks.
pub const TRIES: u8 = 5;
/// How many digits a PIN has, at least and at most.
pub const SHORTEST: usize = 4;
pub const LONGEST: usize = 12;
const SERVICE: &str = "meridian-pin";
const PATIENCE: Duration = Duration::from_secs(5);
// How long PAM may take over a password before it is given up on.
const PAM_PATIENCE: Duration = Duration::from_secs(30);
// Caps total in-flight PIN requests across the host so socket floods cannot
// exhaust worker threads or file descriptors.
const MAX_CONCURRENT_REQUESTS: usize = 32;
// Caps concurrent in-flight PIN requests per UID so one user cannot fill all
// global worker slots and starve PIN checks for other users.
const MAX_REQUESTS_PER_UID: usize = 4;
/// Argon2id's costs, as OWASP has them for passwords: a guess at a stolen
/// file costs 19 MiB and two passes.
const MEMORY_KIB: u32 = 19 * 1024;
const ITERATIONS: u32 = 2;
const LANES: u32 = 1;
const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// Whether the caller has a PIN, how long, and how many tries are left.
    State,
    Check {
        pin: Zeroizing<String>,
    },
    /// Sets the PIN, or changes it, the count starting again.
    Set {
        password: Zeroizing<String>,
        pin: Zeroizing<String>,
    },
    Remove {
        password: Zeroizing<String>,
    },
    /// The password unlocked: the PIN may be tried again.
    Reset {
        password: Zeroizing<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    /// The caller's PIN, how many digits it has if there is one.
    State {
        length: Option<u8>,
        left: u8,
    },
    Right,
    Wrong {
        left: u8,
    },
    /// No PIN, or no tries left: only the password unlocks.
    Spent,
    Done,
    WrongPassword,
    /// A PIN of other than 4 to 12 digits.
    Invalid,
    /// What could not be done, and why.
    Failed {
        text: String,
    },
}

/// Asks mdm, for whoever runs this.
///
/// # Errors
/// When mdm is not there to ask, or does not answer.
pub fn ask(request: &Request) -> io::Result<Reply> {
    let path = std::env::var_os(SOCKET_VARIABLE).map_or_else(|| PathBuf::from(SOCKET), Into::into);
    let stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(PAM_PATIENCE + PATIENCE))?;
    protocol::send(&mut &stream, request)?;
    protocol::receive(&mut BufReader::new(&stream))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "mdm did not answer"))
}

/// Whether `pin` is one a person may set.
pub fn valid(pin: &str) -> bool {
    (SHORTEST..=LONGEST).contains(&pin.len()) && pin.bytes().all(|byte| byte.is_ascii_digit())
}

/// A PIN as kept: its hash and how it was made, its length, and the wrong
/// tries since the last right one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    memory_kib: u32,
    iterations: u32,
    lanes: u32,
    salt: [u8; SALT_LEN],
    hash: [u8; HASH_LEN],
    length: u8,
    failures: u8,
}

impl Kept {
    fn new(pin: &str) -> Option<Self> {
        let mut salt = [0; SALT_LEN];
        getrandom::fill(&mut salt).ok()?;
        let mut kept = Self {
            memory_kib: MEMORY_KIB,
            iterations: ITERATIONS,
            lanes: LANES,
            salt,
            hash: [0; HASH_LEN],
            length: u8::try_from(pin.len()).ok()?,
            failures: 0,
        };
        kept.hash = *kept.hashed(pin)?;
        Some(kept)
    }

    fn hashed(&self, pin: &str) -> Option<Zeroizing<[u8; HASH_LEN]>> {
        let params =
            argon2::Params::new(self.memory_kib, self.iterations, self.lanes, Some(HASH_LEN))
                .ok()?;
        let argon =
            argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
        let mut hash = Zeroizing::new([0; HASH_LEN]);
        argon
            .hash_password_into(pin.as_bytes(), &self.salt, &mut *hash)
            .ok()?;
        Some(hash)
    }

    fn matches(&self, pin: &str) -> bool {
        self.hashed(pin).is_some_and(|hash| {
            hash.iter()
                .zip(&self.hash)
                .fold(0, |differs, (a, b)| differs | (a ^ b))
                == 0
        })
    }

    fn left(&self) -> u8 {
        TRIES.saturating_sub(self.failures)
    }
}

/// Everyone's PINs, a file each by uid.
#[derive(Debug, Clone)]
pub struct Pins {
    directory: PathBuf,
    locks: Arc<Mutex<HashMap<u32, Arc<Mutex<()>>>>>,
}

impl Pins {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            locks: Arc::default(),
        }
    }

    fn uid_lock(&self, uid: u32) -> Arc<Mutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(locks.entry(uid).or_default())
    }

    fn path(&self, uid: u32) -> PathBuf {
        self.directory.join(uid.to_string())
    }

    fn read(&self, uid: u32) -> Option<Kept> {
        let text = fs::read(self.path(uid)).ok()?;
        serde_json::from_slice(&text)
            .inspect_err(|error| tracing::warn!("the PIN of {uid} cannot be read: {error}"))
            .ok()
    }

    fn write(&self, uid: u32, kept: &Kept) -> io::Result<()> {
        fs::create_dir_all(&self.directory)?;
        fs::set_permissions(&self.directory, fs::Permissions::from_mode(0o700))?;
        let path = self.path(uid);
        let written = path.with_extension("new");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&written)?;
        file.write_all(&serde_json::to_vec(kept)?)?;
        file.sync_all()?;
        fs::rename(&written, &path)
    }

    fn remove(&self, uid: u32) -> io::Result<()> {
        match fs::remove_file(self.path(uid)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    fn check_pin(&self, uid: u32, pin: &str, lock: &Mutex<()>) -> Reply {
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut kept) = self.read(uid).filter(|kept| kept.left() > 0) else {
            return Reply::Spent;
        };
        let right = kept.matches(pin);
        let failures = if right { 0 } else { kept.failures + 1 };
        if failures != kept.failures {
            kept.failures = failures;
            if let Err(error) = self.write(uid, &kept) {
                return Reply::Failed {
                    text: error.to_string(),
                };
            }
        }
        match (right, kept.left()) {
            (true, _) => Reply::Right,
            (false, 0) => Reply::Spent,
            (false, left) => Reply::Wrong { left },
        }
    }

    fn reset_pin(
        &self,
        uid: u32,
        user: &str,
        password: &str,
        password_right: impl Fn(&str, &str) -> bool,
        lock: &Mutex<()>,
    ) -> Reply {
        {
            let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
            if self.read(uid).is_none() {
                return Reply::Done;
            }
        }
        if !password_right(user, password) {
            return Reply::WrongPassword;
        }
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut kept) = self.read(uid) else {
            return Reply::Done;
        };
        kept.failures = 0;
        self.write(uid, &kept).map_or_else(
            |error| Reply::Failed {
                text: error.to_string(),
            },
            |()| Reply::Done,
        )
    }

    /// Answers `request` from `uid`, who is `user`; `password_right` checks
    /// a password of theirs.
    pub fn answer(
        &self,
        uid: u32,
        user: &str,
        request: Request,
        password_right: impl Fn(&str, &str) -> bool,
    ) -> Reply {
        let failed = |error: io::Error| Reply::Failed {
            text: error.to_string(),
        };
        let lock = self.uid_lock(uid);
        match request {
            Request::State => {
                let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
                let kept = self.read(uid);
                Reply::State {
                    length: kept.as_ref().map(|kept| kept.length),
                    left: kept.as_ref().map_or(0, Kept::left),
                }
            }
            Request::Check { pin } => self.check_pin(uid, &pin, &lock),
            Request::Set { password, pin } => {
                if !valid(&pin) {
                    return Reply::Invalid;
                }
                if !password_right(user, &password) {
                    return Reply::WrongPassword;
                }
                let Some(kept) = Kept::new(&pin) else {
                    return Reply::Failed {
                        text: "the PIN could not be hashed".to_owned(),
                    };
                };
                let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
                self.write(uid, &kept).map_or_else(failed, |()| Reply::Done)
            }
            Request::Remove { password } => {
                if !password_right(user, &password) {
                    return Reply::WrongPassword;
                }
                let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
                self.remove(uid).map_or_else(failed, |()| Reply::Done)
            }
            Request::Reset { password } => {
                self.reset_pin(uid, user, &password, password_right, &lock)
            }
        }
    }
}

#[derive(Default)]
struct Slots {
    total: usize,
    per_uid: HashMap<u32, usize>,
}

impl Slots {
    fn acquire(slots: &Arc<Mutex<Self>>, uid: u32) -> Option<SlotGuard> {
        let mut state = slots.lock().unwrap_or_else(PoisonError::into_inner);
        let active = state.per_uid.get(&uid).copied().unwrap_or(0);
        if state.total >= MAX_CONCURRENT_REQUESTS || active >= MAX_REQUESTS_PER_UID {
            return None;
        }
        state.total += 1;
        *state.per_uid.entry(uid).or_default() += 1;
        Some(SlotGuard {
            slots: Arc::clone(slots),
            uid,
        })
    }
}

struct SlotGuard {
    slots: Arc<Mutex<Slots>>,
    uid: u32,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let mut state = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        state.total = state.total.saturating_sub(1);
        if let Some(count) = state.per_uid.get_mut(&self.uid) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                state.per_uid.remove(&self.uid);
            }
        }
    }
}

fn reject(stream: &UnixStream, text: String) {
    // Non-blocking write prevents an unreading peer from stalling accept.
    let _ = stream.set_nonblocking(true);
    let _ = protocol::send(&mut &*stream, &Reply::Failed { text });
}

/// Answers the PIN requests that come to `listener` concurrently with per-UID
/// and total bounds, for as long as it listens. `person` names the uid of
/// someone who may have a PIN, none for anyone else.
pub fn serve(
    listener: &UnixListener,
    pins: &Pins,
    person: impl Fn(u32) -> Option<String> + Sync,
    password_right: impl Fn(&str, &str) -> bool + Sync,
) {
    let slots = Arc::new(Mutex::new(Slots::default()));
    thread::scope(|scope| {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                continue;
            };
            let Ok(uid) = peer_uid(&stream) else {
                continue;
            };
            let Some(user) = person(uid) else {
                reject(&stream, format!("{uid} is no one who logs in here"));
                continue;
            };
            let Some(guard) = Slots::acquire(&slots, uid) else {
                reject(&stream, "too many concurrent PIN requests".to_owned());
                continue;
            };
            let check_password = &password_right;
            let spawned = thread::Builder::new()
                .name("pin-request".to_owned())
                .spawn_scoped(scope, move || {
                    let _slot = guard;
                    if let Err(error) = answer_one(&stream, pins, uid, &user, check_password) {
                        tracing::debug!("a PIN request went unanswered: {error}");
                    }
                });
            if let Err(error) = spawned {
                tracing::warn!("cannot spawn PIN request worker: {error}");
            }
        }
    });
}

fn answer_one(
    stream: &UnixStream,
    pins: &Pins,
    uid: u32,
    user: &str,
    password_right: impl Fn(&str, &str) -> bool,
) -> io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let Some(request) = protocol::receive(&mut BufReader::new(stream))? else {
        return Ok(());
    };
    let reply = pins.answer(uid, user, request, password_right);
    protocol::send(&mut &*stream, &reply)
}

fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = libc::socklen_t::try_from(size_of::<libc::ucred>()).unwrap_or(0);
    // SAFETY: the buffer and its length are a ucred's, which SO_PEERCRED
    // fills.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut credentials).cast(),
            &raw mut length,
        )
    };
    if result == 0 {
        Ok(credentials.uid)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Whether `password` is `user`'s, asked of `program --verify`, which PAM
/// may take a while over and which is given up on after [`PAM_PATIENCE`].
pub fn password_right(program: &Path, user: &str, password: &str) -> bool {
    let child = Command::new(program)
        .arg("--verify")
        .arg(user)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            tracing::warn!("cannot check a password: {error}");
            return false;
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(password.as_bytes());
    }
    let until = Instant::now() + PAM_PATIENCE;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < until => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// `mdm --verify USER`: whether the password on standard input is USER's,
/// as PAM's meridian-pin service checks it, told by the exit status.
pub fn verify(arguments: &[String]) -> ExitCode {
    let [user] = arguments else {
        return ExitCode::FAILURE;
    };
    let mut password = Zeroizing::new(String::new());
    if io::stdin()
        .take(u64::try_from(protocol::MAX_LINE_BYTES).unwrap_or(u64::MAX))
        .read_to_string(&mut password)
        .is_err()
    {
        return ExitCode::FAILURE;
    }
    let checked =
        Pam::start(SERVICE, user, Box::new(Answering(password))).and_then(|mut pam| pam.verify());
    match checked {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::info!("the password of {user} was refused: {error}");
            ExitCode::FAILURE
        }
    }
}

struct Answering(Zeroizing<String>);

impl Conversation for Answering {
    fn ask(&mut self, _: &str, secret: bool) -> Option<Zeroizing<String>> {
        secret.then(|| self.0.clone())
    }

    fn tell(&mut self, text: &str, _: bool) {
        tracing::info!("{text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UID: u32 = 1000;

    fn secret(text: &str) -> Zeroizing<String> {
        Zeroizing::new(text.to_owned())
    }

    fn right(_: &str, password: &str) -> bool {
        password == "hunter2"
    }

    fn ask(pins: &Pins, request: Request) -> Reply {
        pins.answer(UID, "ada", request, right)
    }

    fn set(pins: &Pins, pin: &str) -> Reply {
        ask(
            pins,
            Request::Set {
                password: secret("hunter2"),
                pin: secret(pin),
            },
        )
    }

    fn check(pins: &Pins, pin: &str) -> Reply {
        ask(pins, Request::Check { pin: secret(pin) })
    }

    #[test]
    fn a_pin_set_with_the_password_unlocks_and_another_does_not() {
        let directory = tempfile::tempdir().unwrap();
        let pins = Pins::new(directory.path().join("pins"));
        assert_eq!(
            ask(&pins, Request::State),
            Reply::State {
                length: None,
                left: 0
            }
        );
        assert_eq!(check(&pins, "1234"), Reply::Spent);
        assert_eq!(set(&pins, "4711"), Reply::Done);
        assert_eq!(
            ask(&pins, Request::State),
            Reply::State {
                length: Some(4),
                left: TRIES
            }
        );
        assert_eq!(check(&pins, "4711"), Reply::Right);
        assert_eq!(check(&pins, "4712"), Reply::Wrong { left: TRIES - 1 });
        assert_eq!(check(&pins, "4711"), Reply::Right);
        assert_eq!(
            ask(&pins, Request::State),
            Reply::State {
                length: Some(4),
                left: TRIES
            }
        );
    }

    #[test]
    fn after_five_wrong_ones_only_the_password_lets_it_be_tried_again() {
        let directory = tempfile::tempdir().unwrap();
        let pins = Pins::new(directory.path());
        assert_eq!(set(&pins, "4711"), Reply::Done);
        for left in (1..TRIES).rev() {
            assert_eq!(check(&pins, "0000"), Reply::Wrong { left });
        }
        assert_eq!(check(&pins, "0000"), Reply::Spent);
        assert_eq!(
            check(&pins, "4711"),
            Reply::Spent,
            "the right one after all"
        );
        let reset = |password: &str| {
            ask(
                &pins,
                Request::Reset {
                    password: secret(password),
                },
            )
        };
        assert_eq!(reset("guess"), Reply::WrongPassword);
        assert_eq!(check(&pins, "4711"), Reply::Spent);
        assert_eq!(reset("hunter2"), Reply::Done);
        assert_eq!(check(&pins, "4711"), Reply::Right);
    }

    #[test]
    fn setting_and_removing_take_the_password_and_a_pin_of_four_to_twelve_digits() {
        let directory = tempfile::tempdir().unwrap();
        let pins = Pins::new(directory.path());
        for pin in ["123", "1234567890123", "12a4", "١٢٣٤", ""] {
            assert_eq!(set(&pins, pin), Reply::Invalid, "{pin:?}");
        }
        let wrongly = Request::Set {
            password: secret("guess"),
            pin: secret("4711"),
        };
        assert_eq!(ask(&pins, wrongly), Reply::WrongPassword);
        assert_eq!(check(&pins, "4711"), Reply::Spent);
        assert_eq!(set(&pins, "123456789012"), Reply::Done);
        let remove = |password: &str| {
            ask(
                &pins,
                Request::Remove {
                    password: secret(password),
                },
            )
        };
        assert_eq!(remove("guess"), Reply::WrongPassword);
        assert_eq!(check(&pins, "123456789012"), Reply::Right);
        assert_eq!(remove("hunter2"), Reply::Done);
        assert_eq!(check(&pins, "123456789012"), Reply::Spent);
    }

    #[test]
    fn a_pin_is_kept_hashed_for_root_alone() {
        let directory = tempfile::tempdir().unwrap();
        let pins = Pins::new(directory.path().join("pins"));
        assert_eq!(set(&pins, "4711"), Reply::Done);
        let file = directory.path().join("pins").join(UID.to_string());
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(&directory.path().join("pins")), 0o700);
        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("4711"), "{text}");
        assert!(
            !directory.path().join("pins").join("1000.new").exists(),
            "the file written along the way left behind"
        );
    }

    #[test]
    fn each_uid_has_its_own() {
        let directory = tempfile::tempdir().unwrap();
        let pins = Pins::new(directory.path());
        assert_eq!(set(&pins, "4711"), Reply::Done);
        let other = pins.answer(
            UID + 1,
            "bob",
            Request::Check {
                pin: secret("4711"),
            },
            right,
        );
        assert_eq!(other, Reply::Spent);
    }

    #[test]
    fn the_socket_answers_for_the_caller_s_own_uid() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("pin");
        let listener = UnixListener::bind(&socket).unwrap();
        let pins = Pins::new(directory.path().join("pins"));
        let me = own_uid();
        thread::spawn(move || {
            serve(
                &listener,
                &pins,
                move |uid| (uid == me).then(|| "me".to_owned()),
                right,
            );
        });
        let ask = |request: &Request| {
            let stream = UnixStream::connect(&socket).unwrap();
            protocol::send(&mut &stream, request).unwrap();
            protocol::receive::<Reply>(&mut BufReader::new(&stream))
                .unwrap()
                .unwrap()
        };
        let set = Request::Set {
            password: secret("hunter2"),
            pin: secret("4711"),
        };
        assert_eq!(ask(&set), Reply::Done);
        assert_eq!(
            ask(&Request::Check {
                pin: secret("4711")
            }),
            Reply::Right
        );
        assert!(directory.path().join("pins").join(me.to_string()).is_file());
        // A line past the limit is never read whole.
        let stream = UnixStream::connect(&socket).unwrap();
        let long = vec![b'x'; 64 * 1024];
        let _ = (&stream).write_all(&long);
        let _ = (&stream).write_all(b"\n");
        assert_eq!(
            ask(&Request::Check {
                pin: secret("4711")
            }),
            Reply::Right
        );
    }

    fn own_uid() -> u32 {
        // SAFETY: getuid cannot fail.
        unsafe { libc::getuid() }
    }

    #[test]
    fn non_login_uid_is_rejected_before_reading() {
        let directory = tempfile::tempdir().expect("tempdir creates");
        let socket = directory.path().join("pin");
        let listener = UnixListener::bind(&socket).expect("listener binds");
        let pins = Pins::new(directory.path().join("pins"));
        thread::spawn(move || {
            serve(&listener, &pins, |_| None, right);
        });

        let stream = UnixStream::connect(&socket).expect("client connects");
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("read timeout sets");
        let reply = protocol::receive::<Reply>(&mut BufReader::new(&stream))
            .expect("non-login caller must receive an immediate refusal without sending bytes");
        assert!(
            matches!(reply, Some(Reply::Failed { .. })),
            "expected Failed refusal, got {reply:?}"
        );
    }

    #[test]
    fn idle_connection_does_not_starve_other_pin_requests() {
        let directory = tempfile::tempdir().expect("tempdir creates");
        let socket = directory.path().join("pin");
        let listener = UnixListener::bind(&socket).expect("listener binds");
        let pins = Pins::new(directory.path().join("pins"));
        let me = own_uid();
        thread::spawn(move || {
            serve(
                &listener,
                &pins,
                move |uid| (uid == me).then(|| "me".to_owned()),
                right,
            );
        });

        let _idle = UnixStream::connect(&socket).expect("idle client connects");
        thread::sleep(Duration::from_millis(50));

        let client = UnixStream::connect(&socket).expect("second client connects");
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("read timeout sets");
        protocol::send(&mut &client, &Request::State).expect("State sends");
        let reply = protocol::receive::<Reply>(&mut BufReader::new(&client))
            .expect("State must not be starved by an idle connection");
        assert_eq!(
            reply,
            Some(Reply::State {
                length: None,
                left: 0,
            })
        );
    }

    #[test]
    fn per_uid_limit_rejects_excess_connections_and_releases_on_close() {
        let directory = tempfile::tempdir().expect("tempdir creates");
        let socket = directory.path().join("pin");
        let listener = UnixListener::bind(&socket).expect("listener binds");
        let pins = Pins::new(directory.path().join("pins"));
        let me = own_uid();
        thread::spawn(move || {
            serve(
                &listener,
                &pins,
                move |uid| (uid == me).then(|| "me".to_owned()),
                right,
            );
        });

        let mut held: Vec<UnixStream> = (0..MAX_REQUESTS_PER_UID)
            .map(|_| UnixStream::connect(&socket).expect("idle client connects"))
            .collect();
        thread::sleep(Duration::from_millis(50));

        let extra = UnixStream::connect(&socket).expect("extra client connects");
        extra
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("read timeout sets");
        let refused = protocol::receive::<Reply>(&mut BufReader::new(&extra))
            .expect("excess connection must be refused promptly");
        assert!(
            matches!(refused, Some(Reply::Failed { .. })),
            "expected concurrency refusal, got {refused:?}"
        );

        held.pop();
        thread::sleep(Duration::from_millis(50));

        let client = UnixStream::connect(&socket).expect("client connects after slot freed");
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("read timeout sets");
        protocol::send(&mut &client, &Request::State).expect("State sends");
        let reply = protocol::receive::<Reply>(&mut BufReader::new(&client))
            .expect("State succeeds once a slot is released");
        assert_eq!(
            reply,
            Some(Reply::State {
                length: None,
                left: 0,
            })
        );
    }
}
