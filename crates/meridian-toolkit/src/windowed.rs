//! An app with one main window: its state, its update and the body of its
//! window, with the window itself (its buttons, sidebars, menu, About and
//! Shortcuts dialogs, and the keys closing it) kept by the toolkit.

use std::rc::Rc;

use meridian_style::Choices;
use wayland_client::protocol::wl_surface::WlSurface;

use crate::{
    about::About,
    app::{Component, Context, Sender, Surface},
    app_window::{AppWindow, AppWindowMessage, Body},
    display::Display,
    files,
    shortcuts::ShortcutSection,
    subscription::Subscription,
    surface::WindowOptions,
};

/// An app showing one main window, started by
/// [`Program::run`](crate::Program::run): what it keeps, how its messages
/// change that, and the body of the window described from it.
pub trait App: 'static {
    /// What its views tell it, as they are used.
    type Message: Clone + 'static;

    fn update(&mut self, message: Self::Message);

    /// What its window shows. `cx` tells the style and how the window is:
    /// whether it is narrow, on a phone, and how big.
    fn body(&self, cx: &Context) -> Body<Self::Message>;

    /// The choices its style is made of, from the `session`'s.
    fn choices(&self, session: Choices) -> Choices {
        session
    }

    /// The work that keeps running for it as it is: what the toolkit
    /// starts, keeps and stops after each update.
    fn subscriptions(&self, _cx: &Context) -> Vec<Subscription<Self::Message>> {
        Vec::new()
    }

    /// Whether its window shows: false for a program that
    /// [keeps running](crate::Program::keeps_running) between uses, as one
    /// waiting for calls does, while it is not in use. Such an app hides
    /// its window by telling itself a message from
    /// [`Body::on_close`] in place of closing.
    fn shows(&self) -> bool {
        true
    }
}

/// What the window of an app is told: the app's own messages, the
/// window's, and that it closes.
#[derive(Clone)]
pub enum Told<M> {
    App(M),
    Window(AppWindowMessage),
    Close,
    /// The window's surface was made.
    Made(WlSurface),
}

pub(crate) struct Made {
    pub(crate) options: WindowOptions,
    pub(crate) about: About,
    pub(crate) shortcuts: Vec<ShortcutSection>,
}

/// An app in its main window, run as a component: what
/// [`Program::show_on`](crate::Program::show_on) shows and the test driver
/// runs.
pub struct Windowed<A> {
    app: A,
    window: AppWindow,
    display: Option<Display>,
    options: WindowOptions,
    closed: bool,
}

impl<A: App> Windowed<A> {
    /// The app, as it is.
    pub fn app(&self) -> &A {
        &self.app
    }

    pub(crate) fn new(
        sender: &Sender<Told<A::Message>>,
        display: Option<&Display>,
        made: Made,
        build: impl FnOnce(Sender<A::Message>) -> A,
    ) -> Self {
        let closing = sender.clone();
        sender
            .asks()
            .close
            .replace(Some(Rc::new(move || closing.send(Told::Close))));
        let telling = sender.clone();
        sender.asks().not_opened.replace(Some(Rc::new(move |uri| {
            telling.send(Told::Window(AppWindowMessage::NotOpened(uri)));
        })));
        Self {
            app: build(sender.map(Told::App)),
            window: AppWindow::on(display, made.about, sender, Told::Window)
                .shortcuts(made.shortcuts),
            display: display.cloned(),
            options: made.options,
            closed: false,
        }
    }
}

impl<A: App> Component for Windowed<A> {
    type Message = Told<A::Message>;

    fn update(&mut self, told: Self::Message) {
        match told {
            Told::App(message) => self.app.update(message),
            Told::Window(message) => self.window.update(message),
            Told::Close => self.closed = true,
            // The file chooser comes over the window.
            Told::Made(surface) => {
                if let Some(display) = self.display.clone() {
                    files::over(move || display.export(&surface));
                }
            }
        }
    }

    fn view(&self, cx: &Context) -> Vec<Surface<Self::Message>> {
        if self.closed || !self.app.shows() {
            return Vec::new();
        }
        let cx = Context {
            style: cx.style,
            window: Some(self.window.facts()),
        };
        let told: Rc<dyn Fn(A::Message) -> Self::Message> = Rc::new(Told::App);
        let body = self.app.body(&cx).mapped(&told);
        vec![
            self.window
                .window(
                    "main",
                    self.options.clone(),
                    body,
                    Told::Window,
                    Told::Close,
                    cx.style.corner_scale,
                )
                .on_made(Told::Made),
        ]
    }

    fn choices(&self, session: Choices) -> Choices {
        Choices {
            app: true,
            ..self.app.choices(session)
        }
    }

    fn subscriptions(&self, cx: &Context) -> Vec<Subscription<Self::Message>> {
        let cx = self.window.context(cx);
        (self.app.subscriptions(&cx).into_iter())
            .map(|subscription| subscription.map(Told::App))
            .collect()
    }
}
