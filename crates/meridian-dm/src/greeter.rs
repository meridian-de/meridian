//! A login screen connected to mdm: what it asks answered, a login's
//! questions passed on to it, and the session started once it has one.

use std::{
    io::{self, BufReader},
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use zeroize::Zeroizing;

use crate::{
    protocol::{self, Reply, Request, User},
    sessions::Desktop,
};

/// How long a login just authenticated has to say so before a session is
/// asked of it anyway.
const SETTLING: Duration = Duration::from_secs(1);

/// Why a login did not let someone in, or did not start their session.
#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    /// The login's own word for it, as PAM gave it.
    #[error("{0}")]
    Refused(String),
    #[error("no one is logged in")]
    NoOneLoggedIn,
    #[error("cannot start a worker: {0}")]
    Worker(#[source] io::Error),
    #[error("a worker came without its pipes")]
    Pipes,
    #[error("the login ended")]
    Ended,
    #[error("the login ended: {0}")]
    Lost(#[source] io::Error),
    #[error("the login said {0:?}")]
    Unexpected(Reply),
    #[error("cannot go back to the session: {0}")]
    Back(#[source] io::Error),
}

/// Asks the person logging in, through the login screen.
pub trait Conversation {
    /// Asks `text`, the answer hidden as it is typed when `secret`; none
    /// when the login was given up.
    fn ask(&mut self, text: &str, secret: bool) -> Option<Zeroizing<String>>;
    /// Shows `text`, as an error or not.
    fn tell(&mut self, text: &str, error: bool);
    /// Registers a hook that interrupts authentication when canceled outside `ask`.
    fn on_cancel(&mut self, _cancel: Box<dyn FnOnce() + Send>) {}
}

/// One person's login: who they are, checked, then their session.
pub trait Login: Send + 'static {
    /// What is left of a session once started, for mdm to wait on.
    type Session;

    /// Checks that whoever logs in is `user`, asking through
    /// `conversation`.
    ///
    /// # Errors
    /// Why they are not let in.
    fn authenticate(
        &mut self,
        user: &str,
        conversation: &mut dyn Conversation,
    ) -> Result<(), LoginError>;

    /// Starts the session of the user authenticated, as `desktop`.
    ///
    /// # Errors
    /// Why it did not start.
    fn start(&mut self, desktop: &Desktop) -> Result<Self::Session, LoginError>;
}

/// What a login screen is shown.
pub struct Offer {
    pub users: Vec<User>,
    pub desktops: Vec<Desktop>,
}

type Writer = Arc<Mutex<UnixStream>>;

#[derive(Default)]
struct CancelState {
    canceled: bool,
    hook: Option<Box<dyn FnOnce() + Send>>,
}

#[derive(Clone, Default)]
struct Canceller(Arc<Mutex<CancelState>>);

impl Canceller {
    fn register(&self, hook: Box<dyn FnOnce() + Send>) {
        let run_now = {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if state.canceled {
                Some(hook)
            } else {
                state.hook = Some(hook);
                None
            }
        };
        if let Some(hook) = run_now {
            hook();
        }
    }

    fn clear(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).hook = None;
    }

    fn trigger(&self) {
        let hook = {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            state.canceled = true;
            state.hook.take()
        };
        if let Some(hook) = hook {
            hook();
        }
    }
}

struct Authenticating<L> {
    answers: Sender<Option<Zeroizing<String>>>,
    done: Receiver<(L, bool)>,
    canceller: Canceller,
    thread: JoinHandle<()>,
}

enum State<L> {
    Idle,
    Authenticating(Authenticating<L>),
    Authenticated(L),
}

/// Answers the login screen on `stream` until it goes, then none, or until
/// it starts a session, then that session. `login` makes each login. The
/// stream stays open for as long as the caller keeps it, which is how long
/// the login screen stays.
///
/// # Errors
/// When the stream fails.
pub fn serve<L: Login>(
    stream: &UnixStream,
    offer: &Offer,
    login: impl Fn() -> L,
) -> io::Result<Option<L::Session>> {
    let writer: Writer = Arc::new(Mutex::new(stream.try_clone()?));
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut state = State::Idle;
    let reply = |reply: &Reply| send(&writer, reply);
    loop {
        let Some(request) = protocol::receive::<Request>(&mut reader)? else {
            cancel(&mut state);
            return Ok(None);
        };
        match request {
            Request::Users => reply(&Reply::Users {
                users: offer.users.clone(),
            })?,
            Request::Sessions => reply(&Reply::Sessions {
                sessions: offer.desktops.iter().map(Desktop::session).collect(),
            })?,
            Request::LogIn { user } => {
                cancel(&mut state);
                // Only those the login screen was offered: never root, nor an
                // account without a shell to log in to.
                if !offer.users.iter().any(|offered| offered.name == user) {
                    reply(&Reply::Refused {
                        text: format!("{user} cannot log in here"),
                    })?;
                    continue;
                }
                state = State::Authenticating(authenticate(login(), user, Arc::clone(&writer)));
            }
            Request::Answer { text } => {
                let text = Zeroizing::new(text);
                match &state {
                    State::Authenticating(going) => {
                        let _ = going.answers.send(Some(text));
                    }
                    _ => reply(&failed("nothing was asked"))?,
                }
            }
            Request::Cancel => cancel(&mut state),
            Request::Start { session } => {
                settle(&mut state);
                let State::Authenticated(login) = &mut state else {
                    reply(&failed("no one is logged in"))?;
                    continue;
                };
                let Some(desktop) = offer.desktops.iter().find(|desktop| desktop.id == session)
                else {
                    reply(&failed(&format!("no session {session}")))?;
                    continue;
                };
                match login.start(desktop) {
                    Ok(started) => {
                        reply(&Reply::Started)?;
                        return Ok(Some(started));
                    }
                    Err(error) => reply(&failed(&error.to_string()))?,
                }
            }
        }
    }
}

fn failed(text: &str) -> Reply {
    Reply::Failed {
        text: text.to_owned(),
    }
}

fn send(writer: &Writer, reply: &Reply) -> io::Result<()> {
    let mut stream = writer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    protocol::send(&mut *stream, reply)
}

struct Asking {
    writer: Writer,
    answers: Receiver<Option<Zeroizing<String>>>,
    canceller: Canceller,
}

impl Conversation for Asking {
    fn ask(&mut self, text: &str, secret: bool) -> Option<Zeroizing<String>> {
        let prompt = Reply::Prompt {
            text: text.to_owned(),
            secret,
        };
        send(&self.writer, &prompt).ok()?;
        self.answers.recv().ok().flatten()
    }

    fn tell(&mut self, text: &str, error: bool) {
        let message = Reply::Message {
            text: text.to_owned(),
            error,
        };
        let _ = send(&self.writer, &message);
    }

    fn on_cancel(&mut self, cancel: Box<dyn FnOnce() + Send>) {
        self.canceller.register(cancel);
    }
}

fn authenticate<L: Login>(mut login: L, user: String, writer: Writer) -> Authenticating<L> {
    let (answers, asked) = mpsc::channel();
    let (finished, done) = mpsc::channel();
    let canceller = Canceller::default();
    let worker_canceller = canceller.clone();
    let thread = thread::spawn(move || {
        let mut asking = Asking {
            writer: Arc::clone(&writer),
            answers: asked,
            canceller: worker_canceller.clone(),
        };
        let verdict = login.authenticate(&user, &mut asking);
        worker_canceller.clear();
        let reply = match &verdict {
            Ok(()) => Reply::Authenticated,
            Err(error) => Reply::Refused {
                text: error.to_string(),
            },
        };
        // Given up on, it goes without a word.
        if finished.send((login, verdict.is_ok())).is_ok() {
            let _ = send(&writer, &reply);
        }
    });
    Authenticating {
        answers,
        done,
        canceller,
        thread,
    }
}

fn settle<L>(state: &mut State<L>) {
    let State::Authenticating(going) = state else {
        return;
    };
    match going.done.recv_timeout(SETTLING) {
        Ok((login, true)) => *state = State::Authenticated(login),
        Ok((_, false)) | Err(RecvTimeoutError::Disconnected) => *state = State::Idle,
        Err(RecvTimeoutError::Timeout) => {}
    }
}

fn cancel<L>(state: &mut State<L>) {
    if let State::Authenticating(going) = std::mem::replace(state, State::Idle) {
        drop(going.done);
        let _ = going.answers.send(None);
        going.canceller.trigger();
        let _ = going.thread.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;

    impl Login for Fake {
        type Session = String;

        fn authenticate(
            &mut self,
            user: &str,
            conversation: &mut dyn Conversation,
        ) -> Result<(), LoginError> {
            conversation.tell("hello", false);
            let answer = conversation
                .ask("Password:", true)
                .ok_or_else(|| LoginError::Refused("given up".to_owned()))?;
            if user == "ada" && *answer == "secret" {
                Ok(())
            } else {
                Err(LoginError::Refused("Wrong password".to_owned()))
            }
        }

        fn start(&mut self, desktop: &Desktop) -> Result<String, LoginError> {
            Ok(desktop.exec.clone())
        }
    }

    struct Screen {
        stream: UnixStream,
        reader: BufReader<UnixStream>,
        mdm: JoinHandle<io::Result<Option<String>>>,
    }

    impl Screen {
        fn connect() -> Self {
            let (screen, mdm) = UnixStream::pair().unwrap();
            let offer = Offer {
                users: vec![User {
                    name: "ada".to_owned(),
                    real_name: None,
                    icon: None,
                    last_session: None,
                }],
                desktops: vec![Desktop {
                    id: "meridian".to_owned(),
                    name: "Meridian".to_owned(),
                    exec: "meridian --session".to_owned(),
                    desktop_names: None,
                }],
            };
            let mdm = thread::spawn(move || serve(&mdm, &offer, || Fake));
            Self {
                reader: BufReader::new(screen.try_clone().unwrap()),
                stream: screen,
                mdm,
            }
        }

        fn ask(&mut self, request: &Request) {
            protocol::send(&mut self.stream, request).unwrap();
        }

        fn hear(&mut self) -> Reply {
            protocol::receive(&mut self.reader).unwrap().unwrap()
        }

        fn log_in(&mut self, user: &str, password: &str) -> Reply {
            self.ask(&Request::LogIn {
                user: user.to_owned(),
            });
            assert_eq!(
                self.hear(),
                Reply::Message {
                    text: "hello".to_owned(),
                    error: false
                }
            );
            assert_eq!(
                self.hear(),
                Reply::Prompt {
                    text: "Password:".to_owned(),
                    secret: true
                }
            );
            self.ask(&Request::Answer {
                text: password.to_owned(),
            });
            self.hear()
        }

        fn start(&mut self) -> Reply {
            self.ask(&Request::Start {
                session: "meridian".to_owned(),
            });
            self.hear()
        }
    }

    #[test]
    fn a_person_logged_in_starts_their_session() {
        let mut screen = Screen::connect();
        screen.ask(&Request::Sessions);
        assert!(
            matches!(screen.hear(), Reply::Sessions { sessions } if sessions[0].id == "meridian")
        );
        assert_eq!(screen.log_in("ada", "secret"), Reply::Authenticated);
        assert_eq!(screen.start(), Reply::Started);
        let started = screen.mdm.join().unwrap().unwrap();
        assert_eq!(started.as_deref(), Some("meridian --session"));
    }

    #[test]
    fn a_wrong_password_starts_nothing_and_can_be_tried_again() {
        let mut screen = Screen::connect();
        assert_eq!(
            screen.log_in("ada", "guess"),
            Reply::Refused {
                text: "Wrong password".to_owned()
            }
        );
        assert!(matches!(screen.start(), Reply::Failed { .. }));
        assert_eq!(screen.log_in("ada", "secret"), Reply::Authenticated);
        assert_eq!(screen.start(), Reply::Started);
    }

    #[test]
    fn only_the_people_offered_are_asked_for_a_password() {
        let mut screen = Screen::connect();
        screen.ask(&Request::LogIn {
            user: "root".to_owned(),
        });
        assert!(matches!(screen.hear(), Reply::Refused { .. }));
        assert_eq!(screen.log_in("ada", "secret"), Reply::Authenticated);
    }

    #[test]
    fn a_login_given_up_says_nothing_more() {
        let mut screen = Screen::connect();
        screen.ask(&Request::LogIn {
            user: "ada".to_owned(),
        });
        screen.hear();
        screen.hear();
        screen.ask(&Request::Cancel);
        screen.ask(&Request::Users);
        assert!(matches!(screen.hear(), Reply::Users { .. }));
        assert!(matches!(screen.start(), Reply::Failed { .. }));
    }

    #[test]
    fn the_screen_going_ends_it_with_no_session() {
        let mut screen = Screen::connect();
        screen.ask(&Request::LogIn {
            user: "ada".to_owned(),
        });
        screen.hear();
        screen.stream.shutdown(std::net::Shutdown::Both).unwrap();
        assert_eq!(screen.mdm.join().unwrap().unwrap(), None);
    }

    #[test]
    fn a_line_past_the_limit_is_refused_and_a_fresh_connection_still_works() {
        use std::io::Write as _;

        let mut bad = Screen::connect();
        let oversized = format!(
            "{{\"log_in\":{{\"user\":\"{}\"}}}}\n",
            "a".repeat(protocol::MAX_LINE_BYTES)
        );
        bad.stream.write_all(oversized.as_bytes()).unwrap();
        bad.stream.shutdown(std::net::Shutdown::Write).unwrap();
        let error = bad
            .mdm
            .join()
            .unwrap()
            .expect_err("oversized line should be refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        let mut fresh = Screen::connect();
        fresh.ask(&Request::Users);
        assert!(matches!(fresh.hear(), Reply::Users { .. }));
    }
}
