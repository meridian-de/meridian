//! Streams from the PCs this machine is paired with: a `meridian-stream
//! connect` for each PC connected, which shows it on a workspace of its own
//! and is told what to do on its input, a line each. The password it asks
//! for at every connect, and whether to end it when the user closes it, are
//! asked on the shell's question cards. The Control Center's tile and
//! Settings start them, the latter through the `stream-connect` action.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::OsString,
    rc::Rc,
};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f};
use meridian_paired::{List, Machine};
use zeroize::Zeroizing;

use crate::question::{Answer, Asked, Question, Questions, Typed};

const ACTION: &str = "stream-connect";
const SCHEMA: &str = "org.meridian.stream";
const LAST_PC: &str = "last-pc";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

/// Where a stream started is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Reaching the PC, or waiting for its password.
    Connecting,
    Playing,
    /// Its workspace shows the last picture, waiting to connect again.
    Lost,
}

struct Stream {
    name: String,
    process: gio::Subprocess,
    input: Option<gio::OutputStream>,
    state: State,
    asked: Option<Asked>,
}

pub struct Streams {
    questions: Rc<Questions>,
    pcs: RefCell<Vec<Machine>>,
    running: RefCell<HashMap<String, Stream>>,
    followers: RefCell<Vec<Box<dyn Fn()>>>,
    settings: Option<gio::Settings>,
    watching: Cell<Option<gio::FileMonitor>>,
}

impl Streams {
    pub fn new(questions: Rc<Questions>, application: &gio::Application) -> Rc<Self> {
        let installed = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup(SCHEMA, true))
            .is_some_and(|schema| schema.has_key(LAST_PC));
        let streams = Rc::new(Self {
            questions,
            pcs: RefCell::new(meridian_paired::machines(List::Pcs)),
            running: RefCell::default(),
            followers: RefCell::default(),
            settings: installed.then(|| gio::Settings::new(SCHEMA)),
            watching: Cell::new(None),
        });
        streams.watch_pcs();
        let action = gio::SimpleAction::new(ACTION, Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(&streams);
        action.connect_activate(move |_, key| {
            if let (Some(streams), Some(key)) = (weak.upgrade(), key.and_then(|key| key.str())) {
                streams.connect(key);
            }
        });
        application.add_action(&action);
        streams
    }

    fn watch_pcs(self: &Rc<Self>) {
        let Some(directory) = meridian_paired::directory() else {
            return;
        };
        // Made if missing, for the PCs paired with later to be seen as they come.
        let directory = directory.join("pcs");
        if let Err(error) = meridian_paired::make_private_directory(&directory) {
            tracing::warn!("the PCs paired with are not followed: {error}");
            return;
        }
        let directory = gio::File::for_path(directory);
        let monitor = match directory
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            Ok(monitor) => monitor,
            Err(error) => {
                tracing::warn!("the PCs paired with are not followed: {error}");
                return;
            }
        };
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, _, _, _| {
            if let Some(streams) = weak.upgrade() {
                streams.pcs.replace(meridian_paired::machines(List::Pcs));
                streams.changed();
            }
        });
        self.watching.set(Some(monitor));
    }

    /// Runs `changed` whenever a PC or a stream changes.
    pub fn follow(&self, changed: impl Fn() + 'static) {
        self.followers.borrow_mut().push(Box::new(changed));
    }

    fn changed(&self) {
        for changed in self.followers.borrow().iter() {
            changed();
        }
    }

    /// The PCs paired with, by name, each with where its stream is if one
    /// is started.
    pub fn pcs(&self) -> Vec<(Machine, Option<State>)> {
        let running = self.running.borrow();
        self.pcs
            .borrow()
            .iter()
            .map(|machine| {
                let state = running.get(machine.key()).map(|stream| stream.state);
                (machine.clone(), state)
            })
            .collect()
    }

    /// The key of the PC streamed from last, while it is still paired.
    pub fn last(&self) -> Option<String> {
        let last = self.settings.as_ref()?.string(LAST_PC);
        self.pcs
            .borrow()
            .iter()
            .any(|machine| machine.key() == last)
            .then(|| last.to_string())
    }

    /// Connects to the PC with `key`, or shows its stream when it is
    /// started already, or connects it again once lost.
    pub fn connect(self: &Rc<Self>, key: &str) {
        if let Some(stream) = self.running.borrow().get(key) {
            let line = if stream.state == State::Lost {
                "connect"
            } else {
                "show"
            };
            tell(stream, line.as_bytes());
            return;
        }
        let paired = || {
            self.pcs
                .borrow()
                .iter()
                .find(|machine| machine.key() == key)
                .cloned()
        };
        // Paired a moment ago, it may not have been read yet.
        let machine = paired().or_else(|| {
            self.pcs.replace(meridian_paired::machines(List::Pcs));
            paired()
        });
        let Some(machine) = machine else {
            tracing::warn!("no PC paired with is {key}");
            return;
        };
        match start(&machine) {
            Ok(process) => {
                let input = process.stdin_pipe();
                self.follow_lines(key, &process);
                self.running.borrow_mut().insert(
                    key.to_owned(),
                    Stream {
                        name: machine.name.clone(),
                        process,
                        input,
                        state: State::Connecting,
                        asked: None,
                    },
                );
                self.changed();
            }
            Err(error) => {
                tracing::warn!("the stream from {} did not start: {error}", machine.name);
                tell_failed(&machine.name, &gettext("The stream could not start."));
            }
        }
    }

    /// Ends the stream from the PC with `key`.
    pub fn disconnect(&self, key: &str) {
        if let Some(stream) = self.running.borrow().get(key) {
            tell(stream, b"bye");
        }
    }

    fn follow_lines(self: &Rc<Self>, key: &str, process: &gio::Subprocess) {
        let Some(output) = process.stdout_pipe() else {
            return;
        };
        let (weak, key) = (Rc::downgrade(self), key.to_owned());
        glib::spawn_future_local(async move {
            let lines = gio::DataInputStream::new(&output);
            while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
                let Some(streams) = weak.upgrade() else {
                    return;
                };
                streams.said(&key, &line);
            }
            if let Some(streams) = weak.upgrade() {
                streams.ended(&key);
            }
        });
    }

    fn said(self: &Rc<Self>, key: &str, line: &str) {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let state = match word {
            "password" => {
                self.ask_password(key, None);
                return;
            }
            "wrong" => {
                let wrong = gettext_f("Wrong password. Tries left: {left}.", &[("left", rest)]);
                self.ask_password(key, Some(wrong));
                return;
            }
            "disconnect-asked" => {
                self.ask_to_disconnect(key);
                return;
            }
            "ended" => {
                if let Some(stream) = self.running.borrow().get(key) {
                    tell_failed(&stream.name, &why_it_ended(rest));
                }
                return;
            }
            "playing" => State::Playing,
            "connecting" => State::Connecting,
            "lost" => State::Lost,
            _ => return,
        };
        if state == State::Playing
            && let Some(settings) = &self.settings
            && let Err(error) = settings.set_string(LAST_PC, key)
        {
            tracing::warn!("the PC streamed from last is not kept: {error}");
        }
        if let Some(stream) = self.running.borrow_mut().get_mut(key) {
            stream.state = state;
        }
        self.changed();
    }

    fn ask_password(self: &Rc<Self>, key: &str, wrong: Option<String>) {
        let Some(name) = self.name_of(key) else {
            return;
        };
        let question = Question {
            heading: gettext_f("Connect to {pc}", &[("pc", &name)]),
            body: wrong.unwrap_or_else(|| {
                gettext_f(
                    "Type the password of your account on {pc}.",
                    &[("pc", &name)],
                )
            }),
            answer: gettext("_Connect"),
            kind: Answer::Suggested,
            answer_by_default: true,
            typed: Typed::Password,
        };
        let (answering, leaving) = (Rc::downgrade(self), Rc::downgrade(self));
        let (answered_key, left_key) = (key.to_owned(), key.to_owned());
        let asked = question.ask_or_leave(
            &self.questions,
            move |password| {
                let Some(streams) = answering.upgrade() else {
                    return;
                };
                if let Some(stream) = streams.running.borrow_mut().get_mut(&answered_key) {
                    stream.asked = None;
                    let mut line = Zeroizing::new(b"password ".to_vec());
                    line.extend_from_slice(password.as_str().as_bytes());
                    tell(stream, &line);
                }
            },
            move || {
                if let Some(streams) = leaving.upgrade() {
                    streams.disconnect(&left_key);
                }
            },
        );
        self.keep_asked(key, asked);
    }

    fn ask_to_disconnect(self: &Rc<Self>, key: &str) {
        let Some(name) = self.name_of(key) else {
            return;
        };
        let question = Question {
            heading: gettext_f("Disconnect from {pc}?", &[("pc", &name)]),
            body: gettext("Its apps go on running on the PC."),
            answer: gettext("_Disconnect"),
            kind: Answer::Destructive,
            answer_by_default: false,
            typed: Typed::Nothing,
        };
        let (weak, key_answered) = (Rc::downgrade(self), key.to_owned());
        let asked = question.ask(&self.questions, move |_| {
            if let Some(streams) = weak.upgrade() {
                streams.disconnect(&key_answered);
            }
        });
        self.keep_asked(key, asked);
    }

    fn keep_asked(&self, key: &str, asked: Asked) {
        if let Some(stream) = self.running.borrow_mut().get_mut(key)
            && let Some(before) = stream.asked.replace(asked)
        {
            before.dismiss();
        }
    }

    fn name_of(&self, key: &str) -> Option<String> {
        self.running
            .borrow()
            .get(key)
            .map(|stream| stream.name.clone())
    }

    fn ended(&self, key: &str) {
        let stream = self.running.borrow_mut().remove(key);
        if let Some(stream) = stream {
            if let Some(asked) = stream.asked {
                asked.dismiss();
            }
            stream.process.force_exit();
        }
        self.changed();
    }
}

fn start(machine: &Machine) -> Result<gio::Subprocess, glib::Error> {
    let mut arguments: Vec<OsString> = vec![
        "meridian-stream".into(),
        "connect".into(),
        "--status".into(),
        "--size".into(),
        machine.size.as_arg().into(),
        "--quality".into(),
        machine.quality.as_arg().into(),
    ];
    if let Some(millihertz) = machine.millihertz {
        arguments.extend(["--millihertz".into(), millihertz.to_string().into()]);
    }
    arguments.extend(["--".into(), machine.address.clone().into()]);
    gio::Subprocess::newv(
        &arguments
            .iter()
            .map(OsString::as_os_str)
            .collect::<Vec<_>>(),
        gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_PIPE,
    )
}

fn tell(stream: &Stream, line: &[u8]) {
    let Some(input) = &stream.input else {
        return;
    };
    let mut told = Zeroizing::new(line.to_vec());
    told.push(b'\n');
    if let Err(error) = input.write_all(&told, gio::Cancellable::NONE) {
        tracing::warn!("the stream from {} did not hear it: {error}", stream.name);
    }
}

fn why_it_ended(said: &str) -> String {
    let (kind, rest) = said.split_once(' ').unwrap_or((said, ""));
    match (kind, rest) {
        ("no-answer", _) => gettext(
            "The PC did not answer. It has to be awake and logged in, with streaming allowed.",
        ),
        ("not-paired", _) | ("bye", "this device is not paired with the PC") => {
            gettext("The PC does not know this device any more. Pair with it again.")
        }
        ("bye", "too many wrong passwords") => gettext("Too many wrong passwords."),
        ("bye", "nobody at the PC allowed this") => gettext("Nobody at the PC allowed this."),
        ("bye", "another device took the stream over") => {
            gettext("Another device took the stream over.")
        }
        ("bye", "stopped on the PC") => gettext("The stream was stopped on the PC."),
        ("bye", "the two machines do not speak the same version") => {
            gettext("This device and the PC run different versions. Update both to the same one.")
        }
        ("bye", why) => gettext_f("The PC ended the stream: {why}", &[("why", why)]),
        (_, why) => gettext_f("The stream failed: {why}", &[("why", why)]),
    }
}

fn tell_failed(pc: &str, why: &str) {
    let arguments = (
        gettext("Streaming"),
        0_u32,
        "video-display-symbolic",
        gettext_f("No stream from {pc}", &[("pc", pc)]),
        why,
        Vec::<String>::new(),
        HashMap::<String, glib::Variant>::new(),
        -1_i32,
    )
        .to_variant();
    glib::spawn_future_local(async move {
        let told = async {
            gio::bus_get_future(gio::BusType::Session)
                .await?
                .call_future(
                    Some(NOTIFICATIONS),
                    NOTIFICATIONS_PATH,
                    NOTIFICATIONS,
                    "Notify",
                    Some(&arguments),
                    glib::VariantTy::new("(u)").ok(),
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
        };
        if let Err(error) = told.await {
            tracing::warn!("a stream that failed was not told of: {error}");
        }
    });
}
