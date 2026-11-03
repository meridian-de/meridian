//! The Stream app: the PCs this device is paired with, pairing with one more,
//! and connecting to one, by running this same program for each and following
//! what it says on its status lines.

use std::{cell::RefCell, ffi::OsString, rc::Rc};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{
    Align, Answer, App, ButtonLayout, Component, Display, Keysym, Secret, Sender, Sides, Surface,
    View, WindowOptions, action_row, alert, boxed_list, column, combo_row, entry, header_bar, icon,
    overlay, preferences_group, preferences_page, secret_entry, shade, style::Style, window,
    window_buttons,
};
use zeroize::Zeroizing;

use meridian_paired::{List, Machine};

use crate::{
    net::identity::Identity,
    panel::{self, Panel},
};

const APP_ID: &str = "org.meridian.Stream";
const SURFACE: &str = "stream";
const USUAL_RATES: [u32; 7] = [120_000, 90_000, 75_000, 60_000, 50_000, 45_000, 30_000];
const SIZES: [(&str, Option<(u32, u32)>); 4] = [
    ("auto", None),
    ("native", Some((1, 1))),
    ("3/4", Some((3, 4))),
    ("1/2", Some((1, 2))),
];

/// Runs it until its window is closed, one window however often it is opened.
pub fn run() -> glib::ExitCode {
    let application = gio::Application::builder().application_id(APP_ID).build();
    let shown: Rc<RefCell<Option<Shown>>> = Rc::default();
    application.connect_activate(move |application| present(application, &shown));
    application.run_with_args::<&str>(&[])
}

struct Shown {
    display: Display,
    app: App<Streams>,
}

fn present(application: &gio::Application, shown: &Rc<RefCell<Option<Shown>>>) {
    if let Some(shown) = shown.borrow().as_ref() {
        if let Some(surface) = shown.app.wl_surface(SURFACE) {
            shown.display.activate(None, &surface);
        }
        return;
    }
    let display = match Display::connect() {
        Ok(display) => display,
        Err(error) => {
            tracing::warn!("the Stream app cannot show its window: {error}");
            return;
        }
    };
    let held = application.hold();
    let app = App::new(&display, |sender| Streams::new(sender, held));
    shown.replace(Some(Shown { display, app }));
}

#[derive(Clone)]
enum Message {
    Pick(usize),
    Forget(usize),
    Pairing,
    Address(String),
    Code(String),
    PairNow,
    PairingOver(bool),
    Password(Secret),
    ConnectNow,
    SizeMenu(bool),
    Size(usize),
    RateMenu(bool),
    Rate(usize),
    Said(String),
    ProgramOver,
    Stop,
    Dismiss,
    Close,
}

enum Asking {
    Pair {
        address: String,
        code: String,
        trying: bool,
        wrong: bool,
    },
    Connect(Connecting),
}

struct Connecting {
    pc: usize,
    password: Secret,
    size: usize,
    rate: usize,
    menu_open: Option<Menu>,
    told: Option<String>,
    wrong: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Size,
    Rate,
}

struct Program {
    running: gio::Subprocess,
    input: Option<gio::OutputStream>,
}

impl Drop for Program {
    fn drop(&mut self) {
        if let Some(input) = self.input.take() {
            let _ = input.close(gio::Cancellable::NONE);
        }
    }
}

struct Streams {
    sender: Sender<Message>,
    held: Option<gio::ApplicationHoldGuard>,
    identity: Option<Identity>,
    pcs: Vec<Machine>,
    panel: Option<Panel>,
    asking: Option<Asking>,
    program: Option<Program>,
    playing: Option<usize>,
    over: Option<String>,
    buttons: ButtonLayout,
}

impl Streams {
    fn new(sender: Sender<Message>, held: gio::ApplicationHoldGuard) -> Self {
        let identity = Identity::load()
            .inspect_err(|error| tracing::warn!("no key to stream with: {error}"))
            .ok();
        let pcs = identity
            .as_ref()
            .map_or_else(Vec::new, |identity| identity.machines(List::Pcs));
        Self {
            sender,
            held: Some(held),
            identity,
            pcs,
            panel: panel::read(None)
                .inspect_err(|error| tracing::warn!("this display's size is not known: {error}"))
                .ok(),
            asking: None,
            program: None,
            playing: None,
            over: None,
            buttons: ButtonLayout::of_session(),
        }
    }

    fn read_pcs(&mut self) {
        if let Some(identity) = &self.identity {
            self.pcs = identity.machines(List::Pcs);
        }
    }

    fn rates(&self) -> Vec<u32> {
        let panel = self.panel.as_ref().map_or(60_000, |panel| panel.millihertz);
        let mut rates = vec![panel, panel / 2];
        rates.extend(USUAL_RATES.into_iter().filter(|&rate| rate <= panel));
        rates.sort_unstable_by(|left, right| right.cmp(left));
        // Rates within a hertz of each other are one choice.
        rates.dedup_by(|lower, higher| higher.abs_diff(*lower) < 1000);
        rates
    }

    fn pick(&mut self, pc: usize) {
        let Some(machine) = self.pcs.get(pc) else {
            return;
        };
        let size = SIZES
            .iter()
            .position(|(said, _)| *said == machine.size.as_arg())
            .unwrap_or(0);
        let rate = machine
            .millihertz
            .and_then(|asked| self.rates().iter().position(|&rate| rate == asked))
            .map_or(0, |at| at + 1);
        self.over = None;
        self.asking = Some(Asking::Connect(Connecting {
            pc,
            password: Secret::default(),
            size,
            rate,
            menu_open: None,
            told: None,
            wrong: None,
        }));
    }

    fn pair(&mut self) {
        let Some(Asking::Pair {
            address,
            code,
            trying,
            wrong,
        }) = &mut self.asking
        else {
            return;
        };
        if *trying || address.trim().is_empty() || code.trim().is_empty() {
            return;
        }
        *trying = true;
        *wrong = false;
        let arguments = [
            program_name(),
            "pair-enter".into(),
            "--".into(),
            address.trim().to_owned().into(),
        ];
        let line = format!("{}\n", code.trim());
        let sender = self.sender.clone();
        let started = gio::Subprocess::newv(
            &arguments
                .iter()
                .map(OsString::as_os_str)
                .collect::<Vec<_>>(),
            gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
        );
        match started {
            Ok(program) => {
                glib::spawn_future_local(async move {
                    let paired = program.communicate_utf8_future(Some(line)).await.is_ok()
                        && program.is_successful();
                    sender.send(Message::PairingOver(paired));
                });
            }
            Err(error) => {
                tracing::warn!("cannot start pairing: {error}");
                sender.send(Message::PairingOver(false));
            }
        }
    }

    fn connect(&mut self) {
        let rates = self.rates();
        let Some(Asking::Connect(connecting)) = &mut self.asking else {
            return;
        };
        if connecting.password.is_empty() {
            return;
        }
        // Asked again for a password, the program is waiting for it.
        if let Some(program) = &self.program {
            if connecting.told.is_none() {
                connecting.told = Some(gettext("Checking the password"));
                connecting.wrong = None;
                give_password(program, &connecting.password);
                connecting.password = Secret::default();
            }
            return;
        }
        let Some(machine) = self.pcs.get_mut(connecting.pc) else {
            return;
        };
        let size = SIZES[connecting.size].0;
        let millihertz = connecting.rate.checked_sub(1).and_then(|at| rates.get(at));
        machine.size = meridian_paired::Size::parse(size).unwrap_or_default();
        machine.millihertz = millihertz.copied();
        if let Err(error) = machine.keep() {
            tracing::warn!("what was chosen for {} is not kept: {error}", machine.name);
        }
        let mut arguments = vec![
            program_name(),
            "connect".into(),
            "--status".into(),
            "--size".into(),
            size.into(),
        ];
        if let Some(millihertz) = millihertz {
            arguments.extend(["--millihertz".into(), millihertz.to_string().into()]);
        }
        arguments.extend(["--".into(), machine.address.clone().into()]);
        let started = gio::Subprocess::newv(
            &arguments
                .iter()
                .map(OsString::as_os_str)
                .collect::<Vec<_>>(),
            gio::SubprocessFlags::STDIN_PIPE
                | gio::SubprocessFlags::STDOUT_PIPE
                | gio::SubprocessFlags::STDERR_SILENCE,
        );
        match started {
            Ok(running) => {
                connecting.told = Some(gettext("Connecting"));
                connecting.wrong = None;
                follow_status(&running, &self.sender);
                let input = running.stdin_pipe();
                self.program = Some(Program { running, input });
            }
            Err(error) => {
                tracing::warn!("cannot start the stream: {error}");
                connecting.wrong = Some(gettext("The stream could not start."));
            }
        }
    }

    fn said(&mut self, line: &str) {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        match word {
            "password" => {
                if let (Some(Asking::Connect(connecting)), Some(program)) =
                    (&mut self.asking, &self.program)
                {
                    connecting.told = Some(gettext("Checking the password"));
                    give_password(program, &connecting.password);
                    connecting.password = Secret::default();
                }
            }
            "wrong" => {
                if let Some(Asking::Connect(connecting)) = &mut self.asking {
                    connecting.told = None;
                    connecting.wrong = Some(gettext_f(
                        "Wrong password, {left} tries left.",
                        &[("left", rest)],
                    ));
                }
            }
            "asking" => {
                if let Some(Asking::Connect(connecting)) = &mut self.asking {
                    connecting.told = Some(gettext("Waiting for someone at the PC to allow this"));
                }
            }
            "playing" => {
                if let Some(Asking::Connect(connecting)) = self.asking.take() {
                    self.playing = Some(connecting.pc);
                }
            }
            "ended" => self.over = Some(why_it_ended(rest)),
            _ => {}
        }
    }

    fn pc_row(&self, style: &Style, at: usize, pc: &Machine) -> View<Message> {
        let forget =
            overlay([icon("user-trash-symbolic", 16.0).align(Align::Center, Align::Center)])
                .least(34.0, 34.0)
                .radius(17.0)
                .hovered_fill(meridian_toolkit::Paint::Current(0.07))
                .pressed_fill(meridian_toolkit::Paint::Current(0.16))
                .tooltip(gettext("Forget"))
                .on_press(Message::Forget(at))
                .align(Align::Center, Align::Center)
                .key("forget");
        let subtitle = if self.playing == Some(at) {
            gettext("Streaming")
        } else {
            pc.address.clone()
        };
        action_row(
            style,
            pc.name.clone(),
            subtitle,
            [icon("computer-symbolic", 24.0).align(Align::Center, Align::Center)],
            self.playing.is_none().then_some(forget),
            self.playing.is_none().then_some(Message::Pick(at)),
        )
        .key(pc.file.to_string_lossy().into_owned())
    }

    fn list(&self, style: &Style) -> View<Message> {
        let mut rows: Vec<View<Message>> = self
            .pcs
            .iter()
            .enumerate()
            .map(|(at, pc)| self.pc_row(style, at, pc))
            .collect();
        rows.push(
            action_row(
                style,
                gettext("Pair with a PC"),
                String::new(),
                [icon("list-add-symbolic", 24.0).align(Align::Center, Align::Center)],
                [],
                Some(Message::Pairing),
            )
            .key("pair"),
        );
        let mut groups = Vec::new();
        if let Some(pc) = self.playing.and_then(|at| self.pcs.get(at)) {
            groups.push(
                preferences_group(
                    gettext_f("Streaming from {pc}", &[("pc", &pc.name)]),
                    gettext(
                        "Meta+Insert, or five fingers held still, takes the input back from it.",
                    ),
                    None,
                    [boxed_list(
                        style,
                        false,
                        None,
                        [action_row(
                            style,
                            gettext("Stop"),
                            String::new(),
                            [icon("media-playback-stop-symbolic", 24.0)
                                .align(Align::Center, Align::Center)],
                            [],
                            Some(Message::Stop),
                        )],
                    )],
                )
                .key("playing"),
            );
        }
        let description = self.over.clone().unwrap_or_else(|| {
            gettext("Another computer's session, shown here and answering this one's input")
        });
        groups.push(
            preferences_group(
                gettext("PCs"),
                description,
                None,
                [boxed_list(style, false, None, rows)],
            )
            .key("pcs"),
        );
        preferences_page(groups)
    }

    fn pair_dialog(
        style: &Style,
        address: &str,
        code: &str,
        trying: bool,
        wrong: bool,
    ) -> View<Message> {
        let body = if trying {
            gettext("Pairing")
        } else if wrong {
            gettext("That did not work. Check the code and the address, and try again.")
        } else {
            gettext("Turn on Allow Streaming on the PC, and press Pair a Device there.")
        };
        let fields = column([
            field(
                entry(address)
                    .on_input(Message::Address)
                    .placeholder(gettext("The PC's name or address"))
                    .take_focus("address"),
            ),
            field(
                entry(code)
                    .on_input(Message::Code)
                    .on_submit(Message::PairNow)
                    .placeholder(gettext("The code it shows")),
            ),
        ])
        .spacing(12.0);
        alert(
            style,
            gettext("Pair with a PC"),
            body,
            Some(fields),
            vec![
                (gettext("Cancel"), Answer::Plain, Message::Dismiss),
                (gettext("Pair"), Answer::Suggested, Message::PairNow),
            ],
        )
    }

    fn connect_dialog(&self, style: &Style, connecting: &Connecting) -> View<Message> {
        let Some(pc) = self.pcs.get(connecting.pc) else {
            return shade(style, Some(Message::Dismiss));
        };
        let body = connecting
            .told
            .clone()
            .or_else(|| connecting.wrong.clone())
            .unwrap_or_else(|| gettext("The account password on the PC"));
        let mut extra = Vec::new();
        if connecting.told.is_none() {
            extra.push(field(
                secret_entry(&connecting.password)
                    .on_secret_input(Message::Password)
                    .on_submit(Message::ConnectNow)
                    .placeholder(gettext("Password"))
                    .take_focus("password"),
            ));
            let sizes = self.size_names();
            let rates = self.rate_names();
            extra.push(boxed_list(
                style,
                false,
                None,
                [
                    combo_row(
                        style,
                        gettext("Size"),
                        String::new(),
                        &sizes,
                        connecting.size,
                        connecting.menu_open == Some(Menu::Size),
                        Message::SizeMenu(true),
                        Message::Size,
                        Message::SizeMenu(false),
                    )
                    .key("size"),
                    combo_row(
                        style,
                        gettext("Refresh Rate"),
                        String::new(),
                        &rates,
                        connecting.rate,
                        connecting.menu_open == Some(Menu::Rate),
                        Message::RateMenu(true),
                        Message::Rate,
                        Message::RateMenu(false),
                    )
                    .key("rate"),
                ],
            ));
        }
        let mut answers = vec![(gettext("Cancel"), Answer::Plain, Message::Dismiss)];
        if connecting.told.is_none() {
            answers.push((gettext("Connect"), Answer::Suggested, Message::ConnectNow));
        }
        alert(
            style,
            pc.name.clone(),
            body,
            Some(column(extra).spacing(12.0)),
            answers,
        )
    }

    fn size_names(&self) -> Vec<String> {
        SIZES
            .iter()
            .map(|(said, part)| {
                let name = match *said {
                    "auto" => gettext("Automatic"),
                    "native" => gettext("Native"),
                    "3/4" => gettext("Three-Quarters"),
                    _ => gettext("Half"),
                };
                match (part, &self.panel) {
                    (Some(part), Some(panel)) => {
                        let wanted = panel.wanted(*part, panel.millihertz);
                        format!("{name}, {}x{}", wanted.width, wanted.height)
                    }
                    _ => name,
                }
            })
            .collect()
    }

    fn rate_names(&self) -> Vec<String> {
        std::iter::once(gettext("Automatic"))
            .chain(self.rates().into_iter().map(|millihertz| {
                gettext_f(
                    "{hertz} Hz",
                    &[("hertz", &millihertz.div_ceil(1000).to_string())],
                )
            }))
            .collect()
    }
}

fn program_name() -> OsString {
    std::env::current_exe().map_or_else(|_| "meridian-stream".into(), Into::into)
}

fn field(text: View<Message>) -> View<Message> {
    overlay([text.align(Align::Fill, Align::Center).margin(Sides {
        left: 9.0,
        right: 9.0,
        ..Sides::default()
    })])
    .least(0.0, 34.0)
    .radius(9.0)
    .fill(meridian_toolkit::Paint::Current(0.1))
    .focus_within()
}

fn give_password(program: &Program, password: &Secret) {
    let Some(input) = &program.input else {
        return;
    };
    let line = Zeroizing::new(format!("password {}\n", password.as_str()));
    if let Err(error) = input.write_all(line.as_bytes(), gio::Cancellable::NONE) {
        tracing::warn!("the password did not reach the program: {error}");
    }
}

fn follow_status(program: &gio::Subprocess, sender: &Sender<Message>) {
    let (program, sender) = (program.clone(), sender.clone());
    let Some(output) = program.stdout_pipe() else {
        return;
    };
    glib::spawn_future_local(async move {
        let lines = gio::DataInputStream::new(&output);
        while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
            sender.send(Message::Said(line.to_string()));
        }
        let _ = program.wait_future().await;
        sender.send(Message::ProgramOver);
    });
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
        ("lost", _) => gettext("The connection was lost."),
        ("bye", "too many wrong passwords") => gettext("Too many wrong passwords."),
        ("bye", "nobody at the PC allowed this") => gettext("Nobody at the PC allowed this."),
        ("bye", "another device took the stream over") => {
            gettext("Another device took the stream over.")
        }
        ("bye", "stopped on the PC") => gettext("The stream was stopped on the PC."),
        ("bye", why) => gettext_f("The PC ended the stream: {why}", &[("why", why)]),
        (_, why) => gettext_f("The stream failed: {why}", &[("why", why)]),
    }
}

impl Component for Streams {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Pick(pc) => self.pick(pc),
            Message::Forget(pc) => {
                if let Some(machine) = self.pcs.get(pc)
                    && let Err(error) = machine.forget()
                {
                    tracing::warn!("cannot forget {}: {error}", machine.name);
                }
                self.read_pcs();
            }
            Message::Pairing => {
                self.over = None;
                self.asking = Some(Asking::Pair {
                    address: String::new(),
                    code: String::new(),
                    trying: false,
                    wrong: false,
                });
            }
            Message::Address(text) => {
                if let Some(Asking::Pair { address, .. }) = &mut self.asking {
                    *address = text;
                }
            }
            Message::Code(text) => {
                if let Some(Asking::Pair { code, .. }) = &mut self.asking {
                    *code = text;
                }
            }
            Message::PairNow => self.pair(),
            Message::PairingOver(paired) => {
                if paired {
                    self.asking = None;
                } else if let Some(Asking::Pair { trying, wrong, .. }) = &mut self.asking {
                    *trying = false;
                    *wrong = true;
                }
                self.read_pcs();
            }
            Message::Password(text) => {
                if let Some(Asking::Connect(connecting)) = &mut self.asking {
                    connecting.password = text;
                }
            }
            Message::ConnectNow => self.connect(),
            Message::SizeMenu(open) => self.open_menu(open.then_some(Menu::Size)),
            Message::RateMenu(open) => self.open_menu(open.then_some(Menu::Rate)),
            Message::Size(size) => {
                if let Some(Asking::Connect(connecting)) = &mut self.asking {
                    connecting.size = size;
                    connecting.menu_open = None;
                }
            }
            Message::Rate(rate) => {
                if let Some(Asking::Connect(connecting)) = &mut self.asking {
                    connecting.rate = rate;
                    connecting.menu_open = None;
                }
            }
            Message::Said(line) => self.said(line.trim()),
            Message::ProgramOver => {
                self.program = None;
                self.playing = None;
                if matches!(self.asking, Some(Asking::Connect(_))) {
                    self.asking = None;
                }
            }
            Message::Stop => self.program = None,
            Message::Dismiss => {
                if self.asking.take().is_some()
                    && self.playing.is_none()
                    && let Some(program) = self.program.take()
                {
                    program.running.force_exit();
                }
            }
            Message::Close => {
                self.update(Message::Dismiss);
                self.program = None;
                self.held = None;
            }
        }
    }

    fn view(&self, style: &Style) -> Vec<Surface<Message>> {
        if self.held.is_none() {
            return Vec::new();
        }
        let end = window_buttons(&self.buttons.end, false, &Message::Close);
        let page = column([
            header_bar(gettext("Stream"), [], [end]).key("header"),
            self.list(style).expand(true, true).key("list"),
        ]);
        let mut layers = vec![page.key("page")];
        if let Some(asking) = &self.asking {
            layers.push(shade(style, None).key("shade"));
            layers.push(
                match asking {
                    Asking::Pair {
                        address,
                        code,
                        trying,
                        wrong,
                    } => Self::pair_dialog(style, address, code, *trying, *wrong),
                    Asking::Connect(connecting) => self.connect_dialog(style, connecting),
                }
                .key("asking"),
            );
        }
        let root = overlay(layers)
            .on_key(|keystroke| {
                (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                    .then_some(Message::Dismiss)
            })
            .fill(style.dialog.background)
            .foreground(style.dialog.foreground);
        let options = WindowOptions {
            title: gettext("Stream"),
            app_id: APP_ID.to_owned(),
            size: (520, 560),
            least: (360, 294),
            parent: None,
            modal: false,
            corners: 0,
        };
        vec![window(SURFACE, options, root).on_close(Message::Close)]
    }
}

impl Streams {
    fn open_menu(&mut self, menu: Option<Menu>) {
        if let Some(Asking::Connect(connecting)) = &mut self.asking {
            connecting.menu_open = menu;
        }
    }
}
