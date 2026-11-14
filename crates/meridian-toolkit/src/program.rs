//! A program showing a component, one instance of it in a session: started
//! again, it hands what it was started with to the one running, whose
//! window comes forward.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gio::prelude::*;

use crate::{
    app::{App, Component, Sender},
    display::Display,
};

type OnArguments<M> = Box<dyn Fn(&[String]) -> Vec<M>>;

/// A program known to the session by its app id, running its component on
/// the main thread for as long as that shows anything.
pub struct Program<M> {
    id: String,
    arguments: Option<OnArguments<M>>,
    started: Option<M>,
    actions: Vec<gio::SimpleAction>,
    told: Rc<RefCell<Option<Sender<M>>>>,
    keeps_running: bool,
}

impl<M: Clone + 'static> Program<M> {
    /// The program of the app id `id`, as its desktop entry is named.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            arguments: None,
            started: None,
            actions: Vec::new(),
            told: Rc::default(),
            keeps_running: false,
        }
    }

    /// Has the component told what `told` makes of the arguments after the
    /// program's name, each time it is started, the first time too.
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
    pub fn action(self, name: &str, message: M) -> Self {
        let action = gio::SimpleAction::new(name, None);
        let told = Rc::clone(&self.told);
        action.connect_activate(move |_, _| {
            if let Some(sender) = &*told.borrow() {
                sender.send(message.clone());
            }
        });
        self.with_action(action)
    }

    /// Has the component told what `told` makes of the target the
    /// program's action `name` is asked for with, as a notification's
    /// button asks for `app.NAME::TARGET`.
    #[must_use]
    pub fn action_with<T: glib::variant::FromVariant + glib::variant::StaticVariantType>(
        self,
        name: &str,
        told: impl Fn(T) -> M + 'static,
    ) -> Self {
        let action = gio::SimpleAction::new(name, Some(&T::static_variant_type()));
        let sender = Rc::clone(&self.told);
        action.connect_activate(move |_, target| {
            let Some(target) = target.and_then(T::from_variant) else {
                return;
            };
            if let Some(sender) = &*sender.borrow() {
                sender.send(told(target));
            }
        });
        self.with_action(action)
    }

    fn with_action(mut self, action: gio::SimpleAction) -> Self {
        self.actions.push(action);
        self
    }

    /// Runs on while its component shows nothing, as one waiting for
    /// calls does, until the display is gone.
    #[must_use]
    pub fn keeps_running(mut self) -> Self {
        self.keeps_running = true;
        self
    }

    /// Runs the component `build` makes, given what tells it messages and
    /// the display it shows on, or hands what the program was started with
    /// to the one already running; what the program exits with.
    pub fn run<C: Component<Message = M> + 'static>(
        self,
        build: impl FnOnce(Sender<M>, &Display) -> C + 'static,
    ) -> glib::ExitCode {
        let application = gio::Application::builder()
            .application_id(&self.id)
            .flags(
                gio::ApplicationFlags::HANDLES_COMMAND_LINE
                    | gio::ApplicationFlags::SEND_ENVIRONMENT,
            )
            .build();
        for action in &self.actions {
            application.add_action(action);
        }
        let Self {
            arguments,
            started,
            told,
            keeps_running,
            ..
        } = self;
        let running: Rc<RefCell<Option<App<C>>>> = Rc::default();
        let failed = Rc::new(Cell::new(false));
        let build = RefCell::new(Some(build));
        let kept = RefCell::new(None);
        let (made, failing) = (Rc::clone(&running), Rc::clone(&failed));
        application.connect_startup(move |application| {
            let Some(build) = build.take() else {
                return;
            };
            let display = match Display::connect() {
                Ok(display) => display,
                Err(error) => {
                    tracing::error!("cannot show the program's windows: {error}");
                    failing.set(true);
                    return;
                }
            };
            // Its windows gone with the compositor, it ends, to be started
            // again on the next one.
            let quit = application.downgrade();
            display.on_lost(move || {
                if let Some(application) = quit.upgrade() {
                    application.quit();
                }
            });
            let app = App::new(&display, |sender| build(sender, &display));
            told.replace(Some(app.sender()));
            if keeps_running {
                kept.replace(Some(application.hold()));
            } else {
                let held = RefCell::new(None);
                let holding = application.downgrade();
                app.on_showing(move |showing| {
                    let Some(application) = holding.upgrade() else {
                        return;
                    };
                    held.replace(showing.then(|| application.hold()));
                });
            }
            made.replace(Some(app));
        });
        let started_again = started.clone();
        let shown = Rc::clone(&running);
        application.connect_command_line(move |application, command_line| {
            let shown = shown.borrow();
            let Some(app) = shown.as_ref() else {
                return glib::ExitCode::FAILURE;
            };
            let sender = app.sender();
            if let Some(arguments) = &arguments {
                let given: Vec<String> = command_line
                    .arguments()
                    .iter()
                    .skip(1)
                    .map(|argument| argument.to_string_lossy().into_owned())
                    .collect();
                for message in arguments(&given) {
                    sender.send(message);
                }
            }
            if let Some(message) = &started {
                sender.send(message.clone());
            }
            let token = command_line
                .getenv("XDG_ACTIVATION_TOKEN")
                .map(String::from);
            app.present(token);
            // Held until the component's first surfaces are drawn, which
            // the program then runs on for.
            let held = application.hold();
            glib::idle_add_local_once(move || drop(held));
            glib::ExitCode::SUCCESS
        });
        on_activate(&application, Rc::clone(&running), started_again);
        let ran = application.run();
        drop(running.take());
        if failed.get() {
            glib::ExitCode::FAILURE
        } else {
            ran
        }
    }
}

fn on_activate<C: Component + 'static>(
    application: &gio::Application,
    running: Rc<RefCell<Option<App<C>>>>,
    started: Option<C::Message>,
) where
    C::Message: Clone,
{
    application.connect_activate(move |_| {
        let running = running.borrow();
        let Some(app) = running.as_ref() else {
            return;
        };
        if let Some(message) = &started {
            app.sender().send(message.clone());
        }
        app.present(None);
    });
}
