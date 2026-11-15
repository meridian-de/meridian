//! meridian-greeter, the login screen: the lock screen's face on every
//! monitor, run by mdm in a compositor of its own. Whoever is picked logs in through mdm, which
//! asks for what PAM wants, and once in, their session starts in the
//! desktop picked. The login screen ends once the session is in front, and
//! mdm starts it again for the next login.

mod keys;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
};

use gio::{DBusSignalFlags, prelude::*};
use meridian_dm::protocol::{self, Reply, Request, Session, User};
use meridian_face::{
    Face, Line, Parts, Power, Said,
    look::{menu, menu_row},
};
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, App, Component, Context, Display, Locking, Output, Secret, Sender, SessionLock, Surface,
    View, WidgetInput, WidgetLayout, WidgetMaterial, avatar, label, lock_surface, row,
    style::Choices,
};

const DM: &str = "the display manager";
const DEFAULT_SESSION: &str = "meridian";
const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";
const LOGIND_SESSION: &str = "org.freedesktop.login1.Session";
const PEOPLE_WIDTH: f32 = 280.0;
const PERSON_AVATAR: f32 = 48.0;

/// Runs the login screen until a session starts from it; failure when mdm
/// cannot be reached or the compositor refuses the lock.
fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    // The password typed is held here on its way to mdm.
    meridian_keyring::sys::harden();
    meridian_i18n::init();
    let application = gio::Application::builder()
        .application_id("org.meridian.Greeter")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let greeter: Rc<RefCell<Option<App<Greeter>>>> = Rc::default();
    let failed = Rc::new(Cell::new(true));
    let (started, failing) = (Rc::clone(&greeter), Rc::clone(&failed));
    application.connect_activate(move |application| match start(application, &failing) {
        Ok(app) => {
            started.replace(Some(app));
        }
        Err(error) => tracing::error!("{error}"),
    });
    let status = application.run_with_args::<&str>(&[]);
    greeter.take();
    if failed.get() {
        glib::ExitCode::FAILURE
    } else {
        status
    }
}

#[derive(Debug, thiserror::Error)]
enum StartError {
    #[error("{} is not set", protocol::SOCKET_VARIABLE)]
    NoSocket,
    #[error("cannot reach {DM} at {path}: {source}")]
    Unreachable {
        path: String,
        #[source]
        source: glib::Error,
    },
    #[error("cannot show the login screen: {0}")]
    Display(#[from] meridian_toolkit::Error),
}

fn start(
    application: &gio::Application,
    failed: &Rc<Cell<bool>>,
) -> Result<App<Greeter>, StartError> {
    let path = std::env::var(protocol::SOCKET_VARIABLE).map_err(|_| StartError::NoSocket)?;
    let connection = SocketClientExt::connect(
        &gio::SocketClient::new(),
        &gio::UnixSocketAddress::new(std::path::Path::new(&path)),
        gio::Cancellable::NONE,
    )
    .map_err(|source| StartError::Unreachable { path, source })?;
    let display = Display::connect()?;
    let quit = application.downgrade();
    display.on_lost(move || {
        if let Some(application) = quit.upgrade() {
            application.quit();
        }
    });
    let hold = application.hold();
    let app = App::new(&display, |sender| {
        Greeter::new(
            &display,
            sender,
            connection.output_stream(),
            Ending {
                application: application.clone(),
                failed: Rc::clone(failed),
                _hold: hold,
            },
        )
    });
    listen(
        gio::DataInputStream::new(&connection.input_stream()),
        connection,
        &app.sender(),
    );
    Ok(app)
}

fn listen(
    input: gio::DataInputStream,
    connection: gio::SocketConnection,
    sender: &Sender<Message>,
) {
    let sender = sender.clone();
    glib::spawn_future_local(async move {
        // Kept open for as long as mdm is heard.
        let _connection = connection;
        loop {
            let Ok(Some(line)) = input.read_line_utf8_future(glib::Priority::DEFAULT).await else {
                sender.send(Message::Gone);
                return;
            };
            match serde_json::from_str::<Reply>(&line) {
                Ok(reply) => sender.send(Message::Heard(reply)),
                Err(error) => tracing::warn!("{DM} said {line}: {error}"),
            }
        }
    });
}

struct Ending {
    application: gio::Application,
    failed: Rc<Cell<bool>>,
    _hold: gio::ApplicationHoldGuard,
}

#[derive(Clone)]
enum Message {
    Heard(Reply),
    Gone,
    Front(bool),
    Told(Locking),
    Outputs(Vec<Output>),
    Face(Said),
    Pick(usize),
    Touchscreen(bool),
}

struct Greeter {
    display: Display,
    sender: Sender<Message>,
    output: gio::OutputStream,
    ending: Option<Ending>,
    lock: Option<SessionLock>,
    face: Face,
    outputs: Vec<Output>,
    users: Vec<User>,
    user: usize,
    sessions: Vec<Session>,
    asked: bool,
    status: String,
    showing_people: bool,
    started: bool,
    curtained: bool,
    /// Its terminal is in front. A login goes on only while it is, so that
    /// none waits in the background on a password or a finger meant for
    /// the session in front.
    shown: bool,
    talking: bool,
    front: Rc<RefCell<Option<gio::SignalSubscription>>>,
    keys: keys::Keys,
}

impl Greeter {
    fn new(
        display: &Display,
        sender: Sender<Message>,
        output: gio::OutputStream,
        ending: Ending,
    ) -> Self {
        let outputs = sender.clone();
        display.on_outputs(move |listed| outputs.send(Message::Outputs(listed.to_vec())));
        let caps_lock = sender.clone();
        display.on_caps_lock(move |on| caps_lock.send(Message::Face(Said::CapsLock(on))));
        let touch = sender.clone();
        display.on_touchscreen(move |there| touch.send(Message::Touchscreen(there)));
        let mut greeter = Self {
            face: Face::new(Power::All, display, &sender, Message::Face),
            lock: Some(SessionLock::new(display, &sender, Message::Told)),
            display: display.clone(),
            outputs: display.outputs(),
            output,
            ending: Some(ending),
            users: Vec::new(),
            user: 0,
            sessions: Vec::new(),
            asked: false,
            status: String::new(),
            showing_people: false,
            started: false,
            curtained: false,
            shown: true,
            talking: false,
            front: Rc::default(),
            keys: keys::Keys::default(),
            sender,
        };
        if greeter.display.touchscreen() {
            greeter.keys.start();
        }
        greeter.follow_front();
        greeter.send(&Request::Users);
        greeter.send(&Request::Sessions);
        greeter.set_waiting(true);
        greeter
    }

    fn follow_front(&self) {
        let (sender, front) = (self.sender.clone(), Rc::downgrade(&self.front));
        glib::spawn_future_local(async move {
            let bus = match gio::bus_get_future(gio::BusType::System).await {
                Ok(bus) => bus,
                Err(error) => {
                    tracing::warn!(
                        "no system bus to hear if the login screen is in front on: {error}"
                    );
                    return;
                }
            };
            // "auto" is the caller's own session.
            let path = match bus
                .call_future(
                    Some(LOGIND),
                    LOGIND_PATH,
                    LOGIND_MANAGER,
                    "GetSession",
                    Some(&("auto",).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
            {
                Ok(reply) => reply.child_value(0).str().map(str::to_owned),
                Err(error) => {
                    tracing::warn!("logind has no session for the login screen: {error}");
                    return;
                }
            };
            let (Some(front), Some(path)) = (front.upgrade(), path) else {
                return;
            };
            let subscription = bus.subscribe_to_signal(
                Some(LOGIND),
                Some("org.freedesktop.DBus.Properties"),
                Some("PropertiesChanged"),
                Some(&path),
                Some(LOGIND_SESSION),
                DBusSignalFlags::NONE,
                move |signal| {
                    let active = signal
                        .parameters
                        .get::<(String, HashMap<String, glib::Variant>, Vec<String>)>()
                        .and_then(|(_, changed, _)| changed.get("Active")?.get::<bool>());
                    if let Some(active) = active {
                        sender.send(Message::Front(active));
                    }
                },
            );
            front.replace(Some(subscription));
        });
    }

    fn set_shown(&mut self, shown: bool) {
        if std::mem::replace(&mut self.shown, shown) == shown {
            return;
        }
        if shown {
            self.curtained = false;
            self.set_waiting(true);
            self.status.clear();
            // Who can log in, and into what, may have changed meanwhile.
            self.send(&Request::Users);
            self.send(&Request::Sessions);
        } else {
            if std::mem::take(&mut self.talking) {
                self.send(&Request::Cancel);
            }
            self.asked = false;
            self.face.password = Secret::default();
            self.set_waiting(true);
        }
    }

    fn end(&mut self) {
        self.lock = None;
        if let Some(ending) = self.ending.take() {
            ending.failed.set(!self.started);
            ending.application.quit();
        }
    }

    fn gone(&mut self) {
        if !self.started {
            tracing::error!("{DM} is gone");
        }
        if let Some(lock) = &self.lock {
            lock.unlock();
        }
        self.end();
    }

    fn send(&self, request: &Request) {
        let mut line = Vec::new();
        if let Err(error) = protocol::send(&mut line, request)
            .map_err(|error| error.to_string())
            .and_then(|()| {
                self.output
                    .write_all(&line, gio::Cancellable::NONE)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            })
        {
            tracing::error!("cannot reach {DM}: {error}");
        }
        zeroize::Zeroize::zeroize(&mut line);
    }

    fn hear(&mut self, reply: Reply) {
        match reply {
            Reply::Users { users } => {
                self.users = users;
                self.user = 0;
                self.face.desktop = self.their_session();
                self.show_user();
                self.log_in();
            }
            Reply::Sessions { sessions } => {
                self.face.desktops = sessions
                    .iter()
                    .map(|session| session.name.clone())
                    .collect();
                self.sessions = sessions;
                self.face.desktop = self.their_session();
            }
            Reply::Prompt { text, secret } => self.ask(&text, secret),
            Reply::Message { text, error } => {
                if error {
                    self.show_status(text);
                } else {
                    self.face.hint = text;
                    if self.asked {
                        self.face.line = Line::Hint;
                    }
                }
            }
            Reply::Authenticated => {
                let session = self
                    .sessions
                    .get(self.face.desktop)
                    .map_or_else(|| DEFAULT_SESSION.to_owned(), |session| session.id.clone());
                self.send(&Request::Start { session });
            }
            Reply::Refused { text } => {
                self.turned_down(text);
                self.face.refuse();
            }
            Reply::Failed { text } => self.turned_down(text),
            Reply::Started => {
                self.started = true;
                self.talking = false;
                self.curtained = true;
                self.set_waiting(true);
            }
        }
    }

    fn log_in(&mut self) {
        if !self.shown {
            return;
        }
        let Some(user) = self.users.get(self.user).map(|user| user.name.clone()) else {
            self.show_status(gettext("No one can log in"));
            return;
        };
        self.asked = false;
        self.talking = true;
        self.set_waiting(true);
        self.send(&Request::LogIn { user });
    }

    fn ask(&mut self, text: &str, secret: bool) {
        self.asked = true;
        text.trim()
            .trim_end_matches(':')
            .clone_into(&mut self.face.placeholder);
        self.face.secret = secret;
        self.set_waiting(false);
    }

    fn answer(&mut self) {
        if !self.asked {
            return;
        }
        self.asked = false;
        let mut request = Request::Answer {
            text: std::mem::take(&mut self.face.password).as_str().to_owned(),
        };
        self.status.clear();
        self.set_waiting(true);
        self.send(&request);
        if let Request::Answer { text } = &mut request {
            zeroize::Zeroize::zeroize(text);
        }
    }

    fn pick_user(&mut self, index: usize) {
        self.showing_people = false;
        if index == self.user {
            return;
        }
        self.user = index;
        self.face.desktop = self.their_session();
        self.face.password = Secret::default();
        self.status.clear();
        self.face.hint.clear();
        self.show_user();
        self.log_in();
    }

    fn show_user(&mut self) {
        let Some(user) = self.users.get(self.user) else {
            return;
        };
        user.real_name
            .as_deref()
            .unwrap_or(&user.name)
            .clone_into(&mut self.face.name);
        self.face.picture = picture(user);
        self.face.pickable = self.users.len() > 1;
        self.showing_people = false;
    }

    fn their_session(&self) -> usize {
        let last = self
            .users
            .get(self.user)
            .and_then(|user| user.last_session.as_deref());
        last.and_then(|last| self.sessions.iter().position(|session| session.id == last))
            .or_else(|| {
                self.sessions
                    .iter()
                    .position(|session| session.id == DEFAULT_SESSION)
            })
            .unwrap_or(0)
    }

    fn set_waiting(&mut self, waiting: bool) {
        let spinning = waiting && self.shown && !self.curtained;
        self.face.waiting = waiting;
        if spinning {
            self.face.line = Line::Busy;
        } else if self.face.line == Line::Busy {
            self.face.line = if self.status.is_empty() {
                Line::Hint
            } else {
                Line::Status(self.status.clone())
            };
        }
    }

    fn turned_down(&mut self, text: String) {
        self.curtained = false;
        self.show_status(text);
        self.log_in();
    }

    fn show_status(&mut self, text: String) {
        self.face.line = Line::Status(text.clone());
        self.status = text;
    }

    fn said(&mut self, said: Said) {
        match self.face.update(said) {
            Some(Said::Submitted) => self.answer(),
            Some(Said::Person) => {
                self.face.close_menu();
                self.showing_people = true;
            }
            // Escape closes what is open, and with nothing open, forgets
            // what was typed.
            Some(Said::Escape { pressed: true, .. }) => {
                if self.showing_people {
                    self.showing_people = false;
                } else {
                    self.face.password = Secret::default();
                }
            }
            _ => {}
        }
    }

    fn people(&self) -> View<Message> {
        let rows = self.users.iter().enumerate().map(|(index, user)| {
            let shown = user.real_name.as_deref().unwrap_or(&user.name);
            menu_row(
                row![
                    avatar(PERSON_AVATAR, shown).picture(picture(user).as_deref()),
                    label(shown).align(Align::Start, Align::Center),
                ]
                .spacing(12.0)
                .into(),
            )
            .flat_control()
            .on_press(Message::Pick(index))
        });
        menu(rows.collect())
            .min_size(PEOPLE_WIDTH, 0.0)
            .align(Align::Center, Align::End)
    }
}

impl Component for Greeter {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Heard(reply) => self.hear(reply),
            Message::Gone => self.gone(),
            Message::Front(active) => self.set_shown(active),
            Message::Told(Locking::Locked) => {}
            Message::Told(Locking::Finished) => {
                if !self.started {
                    tracing::error!("the compositor refused the login screen");
                }
                self.end();
            }
            Message::Outputs(outputs) => self.outputs = outputs,
            Message::Face(said) => self.said(said),
            Message::Pick(index) => self.pick_user(index),
            Message::Touchscreen(there) => {
                if there {
                    self.keys.start();
                }
            }
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        let Some(lock) = &self.lock else {
            return Vec::new();
        };
        self.outputs
            .iter()
            .map(|output| {
                let parts = Parts {
                    people: (self.users.len() > 1).then(|| self.people()),
                    showing_people: self.showing_people,
                    curtain: Some(self.curtained),
                    ..Parts::default()
                };
                lock_surface(
                    lock,
                    &output.name,
                    self.face.view(output, Message::Face, parts),
                )
            })
            .collect()
    }

    fn choices(&self, session: Choices) -> Choices {
        session.for_login_screen()
    }
}

fn picture(user: &User) -> Option<PathBuf> {
    user.icon
        .as_deref()
        .map(PathBuf::from)
        .filter(|path| path.is_file())
}

fn log() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(tracing_subscriber::filter::LevelFilter::WARN.into())
                .from_env_lossy(),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
}
