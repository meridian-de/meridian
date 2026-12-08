//! A program showing a component, one instance of it in a session: started
//! again, it hands what it was started with to the one running, whose
//! window comes forward.
//!
//! The one running owns the program's id on the session bus and serves
//! `org.freedesktop.Application` at the path made of it, as the desktop
//! entry specification has D-Bus activatable apps do, and
//! `org.meridian.Program`, whose `CommandLine` takes the arguments of a
//! second start.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    process::ExitCode,
    rc::Rc,
};

use zbus::{
    fdo::{self, RequestNameFlags},
    message::Flags,
    zvariant::{OwnedValue, Value},
};

use crate::{
    about::About,
    app::{Component, Running, Sender},
    display::Display,
    shortcuts::ShortcutSection,
    surface::WindowOptions,
    windowed::{App, Made, Windowed},
};

const SERVICE: &str = "--service";
const PROGRAM: &str = "org.meridian.Program";
const TOKEN: &str = "activation-token";

type OnArguments<M> = Box<dyn Fn(&[String]) -> Vec<M>>;
type OnAction<M> = Box<dyn Fn(Option<OwnedValue>) -> Option<M>>;

/// A program known to the session by its app id, running its app or
/// component on the main thread for as long as that shows anything.
pub struct Program<M> {
    id: String,
    arguments: Option<OnArguments<M>>,
    started: Option<M>,
    actions: HashMap<String, OnAction<M>>,
    keeps_running: bool,
    multi_instance: bool,
    name: Option<String>,
    size: (u32, u32),
    min_size: (u32, u32),
    maximized: bool,
    about: Option<About>,
    shortcuts: Vec<ShortcutSection>,
}

impl<M: Clone + 'static> Program<M> {
    /// The program of the app id `id`, as its desktop entry is named.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            arguments: None,
            started: None,
            actions: HashMap::new(),
            keeps_running: false,
            multi_instance: false,
            name: None,
            size: (0, 0),
            min_size: (0, 0),
            maximized: false,
            about: None,
            shortcuts: Vec::new(),
        }
    }

    /// The app's name, its main window's title, and the name its about
    /// dialog tells unless [`Self::about`] says another.
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// How big the app's main window opens, in logical pixels, until the
    /// compositor or the person sizes it; 0 along an axis for what its
    /// body takes.
    #[must_use]
    pub fn size(mut self, width: u32, height: u32) -> Self {
        self.size = (width, height);
        self
    }

    /// The least the app's main window can be made, in logical pixels; 0
    /// along an axis for the least its body takes.
    #[must_use]
    pub fn min_size(mut self, width: u32, height: u32) -> Self {
        self.min_size = (width, height);
        self
    }

    /// Opens the app's main window maximized when `maximized` is true.
    #[must_use]
    pub fn maximized(mut self, maximized: bool) -> Self {
        self.maximized = maximized;
        self
    }

    /// What the about dialog of the app's main window tells.
    #[must_use]
    pub fn about(mut self, about: About) -> Self {
        self.about = Some(about);
        self
    }

    /// The app's own `shortcuts`, listed in its main window's Keyboard
    /// Shortcuts after those every window has; overridden per frame when
    /// [`crate::Body::shortcuts`] is set.
    #[must_use]
    pub fn shortcuts(mut self, shortcuts: Vec<ShortcutSection>) -> Self {
        self.shortcuts = shortcuts;
        self
    }

    /// Has the component told what `told` makes of the arguments after the
    /// program's name, each time it is started, the first time too, and of
    /// the files and links it is asked to open.
    #[must_use]
    pub fn on_arguments(mut self, told: impl Fn(&[String]) -> Vec<M> + 'static) -> Self {
        self.arguments = Some(Box::new(told));
        self
    }

    /// Has the component told `message` each time the program is started,
    /// the first time too, before its first window comes forward: for one
    /// running with no window, to show it.
    #[must_use]
    pub fn on_started(mut self, message: M) -> Self {
        self.started = Some(message);
        self
    }

    /// Has the component told `message` when the program's action `name`
    /// is asked for, as a notification's button asks for `app.NAME`.
    #[must_use]
    pub fn action(mut self, name: &str, message: M) -> Self {
        self.actions
            .insert(name.to_owned(), Box::new(move |_| Some(message.clone())));
        self
    }

    /// Has the component told what `told` makes of the target the
    /// program's action `name` is asked for with, as a notification's
    /// button asks for `app.NAME::TARGET`.
    #[must_use]
    pub fn action_with<T: TryFrom<OwnedValue>>(
        mut self,
        name: &str,
        told: impl Fn(T) -> M + 'static,
    ) -> Self {
        self.actions.insert(
            name.to_owned(),
            Box::new(move |target| T::try_from(target?).ok().map(&told)),
        );
        self
    }

    /// Runs on while its component shows nothing, as one waiting for
    /// calls does, until the display is gone.
    #[must_use]
    pub fn keeps_running(mut self) -> Self {
        self.keeps_running = true;
        self
    }

    /// Runs each invocation as an independent process without claiming a
    /// single-instance D-Bus name or forwarding arguments to a running instance.
    #[must_use]
    pub fn multi_instance(mut self) -> Self {
        self.multi_instance = true;
        self
    }

    /// Runs the app `build` makes, given what tells it messages, in its
    /// main window, or hands what the program was started with to the one
    /// already running; what the program exits with. The window closing
    /// ends the program, unless it keeps running.
    pub fn run<A: App<Message = M>>(
        mut self,
        build: impl FnOnce(Sender<M>) -> A + 'static,
    ) -> ExitCode {
        let made = self.made();
        self.start(
            move |sender, display| Windowed::new(&sender, Some(display), made, build),
            Sender::clone,
        )
    }

    /// Runs the app `build` makes, given what tells it messages and the
    /// display it shows on, as [`Program::run`] does: for an app that asks
    /// the display itself, of its outputs or its clipboard.
    pub fn run_on<A: App<Message = M>>(
        mut self,
        build: impl FnOnce(Sender<M>, &Display) -> A + 'static,
    ) -> ExitCode {
        let made = self.made();
        self.start(
            move |sender, display| {
                Windowed::new(&sender, Some(display), made, |sender| {
                    build(sender, display)
                })
            },
            Sender::clone,
        )
    }

    /// Shows the app `build` makes on `display`, its window made as
    /// [`Program::run_on`] makes it, while the thread's loop is turned:
    /// for a test showing an app on a compositor of its own. Nothing is
    /// served on the bus, and nothing the program was started with is
    /// handed to the app.
    pub fn show_on<A: App<Message = M>>(
        mut self,
        display: &Display,
        build: impl FnOnce(Sender<M>, &Display) -> A,
    ) -> Running<Windowed<A>> {
        let made = self.made();
        Running::new(display, |sender| {
            Windowed::new(&sender, Some(display), made, |sender| {
                build(sender, display)
            })
        })
    }

    fn made(&mut self) -> Made {
        let name = self.name.take().unwrap_or_else(|| self.id.clone());
        Made {
            options: WindowOptions {
                title: name.clone(),
                app_id: self.id.clone(),
                size: self.size,
                min_size: self.min_size,
                maximized: self.maximized,
                ..WindowOptions::default()
            },
            about: self.about.take().unwrap_or_else(|| About {
                name,
                icon: self.id.clone(),
                ..About::default()
            }),
            shortcuts: std::mem::take(&mut self.shortcuts),
            keeps_running: self.keeps_running,
        }
    }

    /// Runs the component `build` makes, given what tells it messages and
    /// the display it shows on, or hands what the program was started with
    /// to the one already running; what the program exits with.
    pub fn run_component<C: Component<Message = M> + 'static>(
        self,
        build: impl FnOnce(Sender<M>, &Display) -> C + 'static,
    ) -> ExitCode {
        self.start(build, Sender::clone)
    }

    fn start<C: Component + 'static>(
        self,
        build: impl FnOnce(Sender<C::Message>, &Display) -> C + 'static,
        outward: impl FnOnce(&Sender<C::Message>) -> Sender<M>,
    ) -> ExitCode {
        let mut arguments: Vec<String> = std::env::args().skip(1).collect();
        let service = arguments.first().is_some_and(|first| first == SERVICE);
        if service {
            arguments.remove(0);
        }
        let token = std::env::var("XDG_ACTIVATION_TOKEN").ok();
        let (asking, asked) = async_channel::unbounded();
        let path = meridian_desktop::launch::object_path(&self.id);
        let names: Vec<String> = self.actions.keys().cloned().collect();
        let bus = if self.multi_instance {
            None
        } else {
            match zbus::block_on(serve(&self.id, &path, asking, names)) {
                Ok(Served::Owner(bus)) => Some(bus),
                Ok(Served::Running(bus)) if service => {
                    drop(bus);
                    return ExitCode::SUCCESS;
                }
                Ok(Served::Running(bus)) => {
                    return hand_over(&bus, &self.id, &path, &arguments, token.as_deref());
                }
                Err(error) => {
                    tracing::warn!("{} runs without one instance kept: {error}", self.id);
                    None
                }
            }
        };
        let mut looping = match meridian_loop::Loop::new() {
            Ok(looping) => looping,
            Err(error) => {
                tracing::error!("cannot run the program's loop: {error}");
                return ExitCode::FAILURE;
            }
        };
        let display = match Display::connect() {
            Ok(display) => display,
            Err(error) => {
                tracing::error!("cannot show the program's windows: {error}");
                return ExitCode::FAILURE;
            }
        };
        let running = MainLoop::default();
        // Its windows gone with the compositor, it ends, to be started
        // again on the next one.
        display.on_lost(meridian_loop::quit);
        let app = Running::new(&display, |sender| build(sender, &display));
        let outward_sender = outward(&app.sender());
        outward_sender
            .asks()
            .quit
            .replace(Some(Rc::new(meridian_loop::quit)));
        let kept = self.keeps_running.then(|| running.hold());
        // Started by the bus, it is held until the call it was started for is
        // answered, or until it shows something: a call to another name it
        // serves of its own (a file manager's, say) is answered that way.
        let waiting = Rc::new(RefCell::new(
            (service && bus.is_some()).then(|| running.hold()),
        ));
        if !self.keeps_running {
            let held = RefCell::new(None);
            let holding = running.clone();
            let waited = waiting.clone();
            app.on_showing(move |showing| {
                held.replace(showing.then(|| holding.hold()));
                if showing {
                    waited.take();
                }
            });
        }
        let told = Rc::new(Told {
            sender: outward_sender,
            app,
            arguments: self.arguments,
            started: self.started,
            actions: self.actions,
            running: running.clone(),
        });
        if !service {
            told.start(&arguments, token);
        }
        let answering = bus.is_some().then(|| {
            let told = Rc::clone(&told);
            meridian_loop::Task::start(async move {
                while let Ok(asked) = asked.recv().await {
                    told.answer(asked);
                    waiting.take();
                }
            })
        });
        running.run(&mut looping);
        // The component goes with it, before the program ends.
        drop(answering);
        drop(told);
        drop(kept);
        drop(bus);
        ExitCode::SUCCESS
    }
}

enum Served {
    Owner(zbus::Connection),
    Running(zbus::Connection),
}

async fn serve(
    id: &str,
    path: &str,
    asking: async_channel::Sender<Asked>,
    actions: Vec<String>,
) -> zbus::Result<Served> {
    let bus = meridian_loop::bus::session().await?;
    let objects = bus.object_server();
    objects
        .at(
            path,
            Application {
                asking: asking.clone(),
                actions,
            },
        )
        .await?;
    objects.at(path, CommandLine { asking }).await?;
    // Not queued, it owns the name or is told another does.
    match bus
        .request_name_with_flags(id, RequestNameFlags::DoNotQueue.into())
        .await
    {
        Ok(_) => Ok(Served::Owner(bus)),
        Err(zbus::Error::NameTaken) => Ok(Served::Running(bus)),
        Err(error) => Err(error),
    }
}

fn hand_over(
    bus: &zbus::Connection,
    id: &str,
    path: &str,
    arguments: &[String],
    token: Option<&str>,
) -> ExitCode {
    let options: HashMap<&str, Value<'_>> = token
        .map(|token| HashMap::from([(TOKEN, Value::from(token))]))
        .unwrap_or_default();
    let sent = zbus::Message::method_call(path, "CommandLine")
        .and_then(|call| call.destination(id))
        .and_then(|call| call.interface(PROGRAM))
        .and_then(|call| call.with_flags(Flags::NoReplyExpected))
        .and_then(|call| call.build(&(arguments, options)))
        .and_then(|call| zbus::block_on(bus.send(&call)));
    match sent {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("cannot hand the arguments to {id} running: {error}");
            ExitCode::FAILURE
        }
    }
}

enum Asked {
    CommandLine(Vec<String>, Option<String>),
    Activate(Option<String>),
    Open(Vec<String>, Option<String>),
    Action(String, Option<OwnedValue>, Option<String>),
}

fn token_in(data: &HashMap<String, OwnedValue>) -> Option<String> {
    [TOKEN, "desktop-startup-id"]
        .iter()
        .find_map(|key| String::try_from(data.get(*key)?.try_clone().ok()?).ok())
}

struct Application {
    asking: async_channel::Sender<Asked>,
    actions: Vec<String>,
}

#[zbus::interface(name = "org.freedesktop.Application")]
impl Application {
    async fn activate(&self, platform_data: HashMap<String, OwnedValue>) {
        let _ = self
            .asking
            .send(Asked::Activate(token_in(&platform_data)))
            .await;
    }

    async fn open(&self, uris: Vec<String>, platform_data: HashMap<String, OwnedValue>) {
        let token = token_in(&platform_data);
        let _ = self.asking.send(Asked::Open(uris, token)).await;
    }

    async fn activate_action(
        &self,
        action_name: String,
        parameter: Vec<OwnedValue>,
        platform_data: HashMap<String, OwnedValue>,
    ) -> fdo::Result<()> {
        let token = token_in(&platform_data);
        if !self.actions.contains(&action_name) {
            return Err(fdo::Error::InvalidArgs(format!(
                "there is no action {action_name}"
            )));
        }
        let target = parameter.into_iter().next();
        let _ = self
            .asking
            .send(Asked::Action(action_name, target, token))
            .await;
        Ok(())
    }
}

struct CommandLine {
    asking: async_channel::Sender<Asked>,
}

#[zbus::interface(name = "org.meridian.Program")]
impl CommandLine {
    /// Takes the arguments a second start was given, with the activation
    /// token it had.
    async fn command_line(&self, arguments: Vec<String>, options: HashMap<String, OwnedValue>) {
        let token = token_in(&options);
        let _ = self.asking.send(Asked::CommandLine(arguments, token)).await;
    }
}

struct Told<C: Component, M> {
    app: Running<C>,
    sender: Sender<M>,
    arguments: Option<OnArguments<M>>,
    started: Option<M>,
    actions: HashMap<String, OnAction<M>>,
    running: MainLoop,
}

impl<C: Component + 'static, M: Clone + 'static> Told<C, M> {
    fn answer(&self, asked: Asked) {
        match asked {
            Asked::CommandLine(arguments, token) | Asked::Open(arguments, token) => {
                self.start(&arguments, token);
            }
            Asked::Activate(token) => self.start(&[], token),
            Asked::Action(name, target, token) => {
                if let Some(message) = self.actions.get(&name).and_then(|told| told(target)) {
                    self.sender.send(message);
                }
                if token.is_some() {
                    self.app.present(token);
                }
                self.hold_until_idle();
            }
        }
    }

    fn start(&self, arguments: &[String], token: Option<String>) {
        let sender = &self.sender;
        if let Some(told) = &self.arguments {
            for message in told(arguments) {
                sender.send(message);
            }
        }
        if let Some(message) = &self.started {
            sender.send(message.clone());
        }
        self.app.present(token);
        self.hold_until_idle();
    }

    fn hold_until_idle(&self) {
        let held = self.running.hold();
        meridian_loop::idle(move || drop(held));
    }
}

#[derive(Clone, Default)]
struct MainLoop {
    held: Rc<Cell<usize>>,
}

struct Hold(MainLoop);

impl MainLoop {
    fn hold(&self) -> Hold {
        self.held.set(self.held.get() + 1);
        Hold(self.clone())
    }

    fn run(&self, looping: &mut meridian_loop::Loop) {
        if self.held.get() > 0
            && let Err(error) = looping.run()
        {
            tracing::error!("the program's loop stopped: {error}");
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let held = self.0.held.get() - 1;
        self.0.held.set(held);
        if held == 0 {
            meridian_loop::quit();
        }
    }
}
