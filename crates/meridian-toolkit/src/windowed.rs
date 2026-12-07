//! An app with a main window (and optional secondary windows): its state,
//! its update and the body of each window, with the window chrome itself
//! (buttons, sidebars, menu, About and Shortcuts dialogs, toasts, and the
//! keys closing it) kept by the toolkit.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    hash::Hash,
    rc::Rc,
};

use meridian_style::Choices;
use wayland_client::{Proxy, protocol::wl_surface::WlSurface};

use crate::{
    about::About,
    app::{Component, Context, Sender, Surface},
    app_window::{AppWindow, AppWindowMessage, Body, WindowGeometry},
    display::Display,
    portal,
    sender::ToastAsk,
    shortcuts::ShortcutSection,
    subscription::Subscription,
    surface::{WindowOptions, WindowState},
    view::Key,
};

/// A secondary window opened alongside an app's main window, returned from
/// [`App::windows`].
pub struct ExtraWindow<M> {
    pub(crate) key: Key,
    pub(crate) options: WindowOptions,
    pub(crate) body: Body<M>,
    pub(crate) parent_main: bool,
}

impl<M> ExtraWindow<M> {
    /// A secondary window known by `key`, titled `title`, showing `body`.
    ///
    /// By default it is parented to the main window (`xdg_toplevel::set_parent`)
    /// so auxiliary tool windows keep their own size without colliding with
    /// remembered app sizes. Call [`Self::independent`] for peer document windows.
    pub fn new(key: impl Hash, title: impl Into<String>, body: Body<M>) -> Self {
        Self {
            key: Key::of(key),
            options: WindowOptions {
                title: title.into(),
                ..WindowOptions::default()
            },
            body,
            parent_main: true,
        }
    }

    /// Initial window size in logical pixels.
    #[must_use]
    pub fn size(mut self, width: u32, height: u32) -> Self {
        self.options.size = (width, height);
        self
    }

    /// Minimum window size in logical pixels.
    #[must_use]
    pub fn min_size(mut self, width: u32, height: u32) -> Self {
        self.options.min_size = (width, height);
        self
    }

    /// Opens the window maximized when `maximized` is true.
    #[must_use]
    pub fn maximized(mut self, maximized: bool) -> Self {
        self.options.maximized = maximized;
        self
    }

    /// Marks the window as modal when `modal` is true.
    #[must_use]
    pub fn modal(mut self, modal: bool) -> Self {
        self.options.modal = modal;
        self
    }

    /// Marks the window as an independent top-level peer instead of transient
    /// for the main window.
    #[must_use]
    pub fn independent(mut self) -> Self {
        self.parent_main = false;
        self
    }

    /// Controls whether the built-in window menu button (Shortcuts / About) is
    /// shown on this window.
    #[must_use]
    pub fn window_menu(mut self, show: bool) -> Self {
        self.body = self.body.window_menu(show);
        self
    }

    /// Replaces the window's [`WindowOptions`].
    #[must_use]
    pub fn options(mut self, options: WindowOptions) -> Self {
        self.options = options;
        self
    }
}

/// An app showing a main window (and optional secondary windows), started by
/// [`Program::run`](crate::Program::run): what it keeps, how its messages
/// change that, and the body of its window described from it.
pub trait App: 'static {
    /// What its views tell it, as they are used.
    type Message: Clone + 'static;

    fn update(&mut self, message: Self::Message);

    /// What its main window shows. `cx` tells the style and how the window
    /// is: whether it is narrow, suspended, and how big.
    fn body(&self, cx: &Context) -> Body<Self::Message>;

    /// Secondary windows open alongside the main window, each managed with
    /// full [`AppWindow`] chrome under its own key.
    fn windows(&self, _cx: &Context) -> Vec<ExtraWindow<Self::Message>> {
        Vec::new()
    }

    /// The choices its style is made of, from the `session`'s.
    fn choices(&self, session: Choices) -> Choices {
        session
    }

    /// The work that keeps running for it as it is: what the toolkit
    /// starts, keeps and stops after each update.
    fn subscriptions(&self, _cx: &Context) -> Vec<Subscription<Self::Message>> {
        Vec::new()
    }

    /// Whether its main window shows: false for a program that
    /// [keeps running](crate::Program::keeps_running) between uses, as one
    /// waiting for calls does, while it is not in use. Such an app hides
    /// its window by telling itself a message from
    /// [`Body::on_close`] in place of closing.
    fn shows(&self) -> bool {
        true
    }
}

enum ChromeEvent {
    Main(AppWindowMessage),
    Extra(Key, AppWindowMessage),
    CloseMain,
    CloseExtra(Key),
    Made(WlSurface),
    Toast(ToastAsk),
}

pub(crate) struct Made {
    pub(crate) options: WindowOptions,
    pub(crate) about: About,
    pub(crate) shortcuts: Vec<ShortcutSection>,
    pub(crate) keeps_running: bool,
}

type OnWindowChange<M> = Rc<dyn Fn(WindowGeometry) -> M>;
type GeometryKey = (u32, u32, WindowState, Option<crate::Output>);

/// An app in its main window (and any secondary windows), run as a
/// component: what [`Program::show_on`](crate::Program::show_on) shows and
/// the test driver runs.
pub struct Windowed<A: App> {
    app: A,
    sender: Sender<A::Message>,
    window: AppWindow,
    extras: RefCell<HashMap<Key, AppWindow>>,
    closed_extras: RefCell<HashSet<Key>>,
    chrome_queue: Rc<RefCell<Vec<ChromeEvent>>>,
    wake: Rc<dyn Fn()>,
    display: Option<Display>,
    about: About,
    shortcuts: Vec<ShortcutSection>,
    options: WindowOptions,
    closed: bool,
    main_shown: Cell<bool>,
    window_change: RefCell<Option<OnWindowChange<A::Message>>>,
    reported_geometry: RefCell<Option<GeometryKey>>,
}

impl<A: App> Windowed<A> {
    /// The app, as it is.
    pub fn app(&self) -> &A {
        &self.app
    }

    #[doc(hidden)]
    pub fn send_window_message(&self, message: AppWindowMessage) {
        self.chrome_queue
            .borrow_mut()
            .push(ChromeEvent::Main(message));
        (self.wake)();
    }

    pub(crate) fn new(
        sender: &Sender<A::Message>,
        display: Option<&Display>,
        made: Made,
        build: impl FnOnce(Sender<A::Message>) -> A,
    ) -> Self {
        let chrome_queue: Rc<RefCell<Vec<ChromeEvent>>> = Rc::default();
        let waking = sender.clone();
        let wake: Rc<dyn Fn()> = Rc::new(move || waking.wake());

        let q = Rc::clone(&chrome_queue);
        let w = Rc::clone(&wake);
        sender.asks().close.replace(Some(Rc::new(move || {
            q.borrow_mut().push(ChromeEvent::CloseMain);
            w();
        })));

        let q = Rc::clone(&chrome_queue);
        let w = Rc::clone(&wake);
        sender.asks().not_opened.replace(Some(Rc::new(move |uri| {
            q.borrow_mut()
                .push(ChromeEvent::Main(AppWindowMessage::NotOpened(uri)));
            w();
        })));

        let q = Rc::clone(&chrome_queue);
        let w = Rc::clone(&wake);
        sender.asks().toast.replace(Some(Rc::new(move |ask| {
            q.borrow_mut().push(ChromeEvent::Toast(ask));
            w();
        })));

        let main_run = Self::dispatch_main(&chrome_queue, &wake);
        let mut window = AppWindow::on_run(display, made.about.clone(), &main_run)
            .shortcuts(made.shortcuts.clone());
        if made.keeps_running {
            let quitter = sender.clone();
            window = window.on_quit(Rc::new(move || quitter.quit()));
        }

        Self {
            app: build(sender.clone()),
            sender: sender.clone(),
            window,
            extras: RefCell::default(),
            closed_extras: RefCell::default(),
            chrome_queue,
            wake,
            display: display.cloned(),
            about: made.about,
            shortcuts: made.shortcuts,
            options: made.options,
            closed: false,
            main_shown: Cell::new(false),
            window_change: RefCell::default(),
            reported_geometry: RefCell::new(None),
        }
    }

    fn next_geometry_message(&self) -> Option<A::Message> {
        let geometry = self.window.geometry()?;
        let key = (
            geometry.width.to_bits(),
            geometry.height.to_bits(),
            geometry.state,
            geometry.output.clone(),
        );
        if self.reported_geometry.borrow().as_ref() == Some(&key) {
            return None;
        }
        let handler = self.window_change.borrow().clone()?;
        *self.reported_geometry.borrow_mut() = Some(key);
        Some(handler(geometry))
    }

    fn clear_portal_parent(&self) {
        if self.main_shown.replace(false) {
            portal::over(|| None);
        }
    }

    fn dispatch_main(
        queue: &Rc<RefCell<Vec<ChromeEvent>>>,
        wake: &Rc<dyn Fn()>,
    ) -> Rc<dyn Fn(AppWindowMessage)> {
        let queue = Rc::clone(queue);
        let wake = Rc::clone(wake);
        Rc::new(move |message| {
            queue.borrow_mut().push(ChromeEvent::Main(message));
            wake();
        })
    }

    fn dispatch_extra(
        queue: &Rc<RefCell<Vec<ChromeEvent>>>,
        wake: &Rc<dyn Fn()>,
        key: Key,
    ) -> Rc<dyn Fn(AppWindowMessage)> {
        let queue = Rc::clone(queue);
        let wake = Rc::clone(wake);
        Rc::new(move |message| {
            queue.borrow_mut().push(ChromeEvent::Extra(key, message));
            wake();
        })
    }
}

impl<A: App> Component for Windowed<A> {
    type Message = A::Message;

    fn update(&mut self, message: Self::Message) {
        self.app.update(message);
    }

    fn poll_internal(&mut self) -> bool {
        let events = std::mem::take(&mut *self.chrome_queue.borrow_mut());
        if events.is_empty() {
            return false;
        }
        let mut changed = false;
        let mut main_event = false;
        for event in events {
            match event {
                ChromeEvent::Main(message) => {
                    changed |= self.window.update_changed(message);
                    main_event = true;
                }
                ChromeEvent::Extra(key, message) => {
                    if let Some(window) = self.extras.borrow_mut().get_mut(&key) {
                        changed |= window.update_changed(message);
                    }
                }
                ChromeEvent::CloseMain => {
                    self.closed = true;
                    self.clear_portal_parent();
                    changed = true;
                }
                ChromeEvent::CloseExtra(key) => {
                    self.closed_extras.borrow_mut().insert(key);
                    changed = true;
                }
                ChromeEvent::Made(surface) => {
                    if !self.closed
                        && self.app.shows()
                        && surface.is_alive()
                        && let Some(display) = self.display.clone()
                    {
                        portal::over(move || display.export(&surface));
                        self.main_shown.set(true);
                    }
                }
                ChromeEvent::Toast(ask) => {
                    self.window.show_toast(ask);
                    changed = true;
                }
            }
        }
        if main_event && let Some(msg) = self.next_geometry_message() {
            self.app.update(msg);
            changed = true;
        }
        changed
    }

    fn view(&self, cx: &Context) -> Vec<Surface<Self::Message>> {
        self.window.reset_size_read();
        let main_cx = self.window.context(cx);
        let mut surfaces = Vec::new();
        if !self.closed && self.app.shows() {
            self.main_shown.set(true);
            let mut body = self.app.body(&main_cx);
            *self.window_change.borrow_mut() = body.window_change.take();
            if let Some(msg) = self.next_geometry_message() {
                self.sender.send(msg);
            }
            let main_run = Self::dispatch_main(&self.chrome_queue, &self.wake);
            let q = Rc::clone(&self.chrome_queue);
            let w = Rc::clone(&self.wake);
            let close_main: Rc<dyn Fn()> = Rc::new(move || {
                q.borrow_mut().push(ChromeEvent::CloseMain);
                w();
            });
            let q = Rc::clone(&self.chrome_queue);
            let w = Rc::clone(&self.wake);
            surfaces.push(
                self.window
                    .managed_window(
                        "main",
                        self.options.clone(),
                        body,
                        main_run,
                        close_main,
                        cx.style.corner_scale,
                    )
                    .on_made_run(move |surface| {
                        q.borrow_mut().push(ChromeEvent::Made(surface));
                        w();
                    }),
            );
        } else {
            self.clear_portal_parent();
        }

        let extra_specs = self.app.windows(&main_cx);
        self.window.note_size_read(main_cx.size_read.get());
        let active_keys: HashSet<Key> = extra_specs.iter().map(|spec| spec.key).collect();
        self.closed_extras
            .borrow_mut()
            .retain(|key| active_keys.contains(key));
        let mut extras = self.extras.borrow_mut();
        extras.retain(|key, _| active_keys.contains(key));
        for spec in extra_specs {
            if self.closed_extras.borrow().contains(&spec.key) {
                continue;
            }
            let key = spec.key;
            let mut options = spec.options;
            if options.app_id.is_empty() {
                options.app_id.clone_from(&self.options.app_id);
            }
            if spec.parent_main && options.parent.is_none() && options.parent_window.is_none() {
                options.parent_window = Some(Key::of("main"));
            }
            let run = Self::dispatch_extra(&self.chrome_queue, &self.wake, key);
            let win = extras.entry(key).or_insert_with(|| {
                AppWindow::on_run(self.display.as_ref(), self.about.clone(), &run)
                    .shortcuts(self.shortcuts.clone())
            });
            let q = Rc::clone(&self.chrome_queue);
            let w = Rc::clone(&self.wake);
            let close_extra: Rc<dyn Fn()> = Rc::new(move || {
                q.borrow_mut().push(ChromeEvent::CloseExtra(key));
                w();
            });
            surfaces.push(win.managed_window(
                key,
                options,
                spec.body,
                run,
                close_extra,
                cx.style.corner_scale,
            ));
        }

        surfaces
    }

    fn choices(&self, session: Choices) -> Choices {
        Choices {
            app: true,
            ..self.app.choices(session)
        }
    }

    fn subscriptions(&self, cx: &Context) -> Vec<Subscription<Self::Message>> {
        let cx = self.window.context(cx);
        let subs = self.app.subscriptions(&cx);
        self.window.note_size_read(cx.size_read.get());
        subs
    }
}

impl<A: App> Drop for Windowed<A> {
    fn drop(&mut self) {
        self.clear_portal_parent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Page, label, testing::Driver};

    struct ReopenApp {
        show: bool,
    }

    impl App for ReopenApp {
        type Message = bool;

        fn update(&mut self, show: bool) {
            self.show = show;
        }

        fn body(&self, _: &Context) -> Body<bool> {
            Body::page(Page::new(label("Main")))
        }

        fn windows(&self, _: &Context) -> Vec<ExtraWindow<bool>> {
            if !self.show {
                return Vec::new();
            }
            vec![ExtraWindow::new(
                "logs",
                "Logs",
                Body::page(Page::new(label("Log lines"))),
            )]
        }
    }

    #[test]
    fn closed_extra_window_reopens_under_same_key_after_leaving_windows() {
        let mut driver = Driver::new(|sender| {
            Windowed::new(
                &sender,
                None,
                Made {
                    options: WindowOptions::default(),
                    about: About::default(),
                    shortcuts: Vec::new(),
                    keeps_running: false,
                },
                |_| ReopenApp { show: true },
            )
        });
        assert!(driver.shows("Log lines"));

        driver.with(|windowed| {
            windowed
                .chrome_queue
                .borrow_mut()
                .push(ChromeEvent::CloseExtra(Key::of("logs")));
        });
        driver.settle();
        assert!(
            !driver.shows("Log lines"),
            "closed extra window stays hidden while still listed"
        );

        driver.send(false);
        assert!(!driver.shows("Log lines"));
        driver.send(true);
        assert!(
            driver.shows("Log lines"),
            "pruned closed key must allow reopening under the same key"
        );
    }

    struct BackgroundApp {
        custom_footer: bool,
        custom_quits: usize,
    }

    impl App for BackgroundApp {
        type Message = ();

        fn update(&mut self, (): ()) {
            self.custom_quits += 1;
        }

        fn body(&self, _: &Context) -> Body<()> {
            let body = Body::page(Page::new(label("Running")))
                .menu(vec![vec![crate::MenuItem::new("Preferences", ())]]);
            if self.custom_footer {
                body.menu_footer(vec![crate::MenuItem::new("Exit App", ()).destructive()])
            } else {
                body
            }
        }
    }

    #[test]
    fn keeps_running_places_quit_after_about_and_menu_footer_overrides_trailing_section() {
        let mut driver = Driver::new(|sender| {
            Windowed::new(
                &sender,
                None,
                Made {
                    options: WindowOptions::default(),
                    about: About::default(),
                    shortcuts: Vec::new(),
                    keeps_running: true,
                },
                |_| BackgroundApp {
                    custom_footer: false,
                    custom_quits: 0,
                },
            )
        });
        driver.press("Window Menu");
        let labels = driver.texts();
        let about_at = labels
            .iter()
            .position(|l| l.starts_with("About"))
            .expect("About item");
        let quit_at = labels.iter().position(|l| l == "Quit").expect("Quit item");
        assert!(
            quit_at > about_at,
            "Quit must appear after About: {labels:?}"
        );
        driver.press("Quit");
        assert!(driver.quit_requested(), "Quit item should request quit");

        let mut custom = Driver::new(|sender| {
            Windowed::new(
                &sender,
                None,
                Made {
                    options: WindowOptions::default(),
                    about: About::default(),
                    shortcuts: Vec::new(),
                    keeps_running: true,
                },
                |_| BackgroundApp {
                    custom_footer: true,
                    custom_quits: 0,
                },
            )
        });
        custom.press("Window Menu");
        let labels = custom.texts();
        let about_at = labels
            .iter()
            .position(|l| l.starts_with("About"))
            .expect("About item");
        let exit_at = labels
            .iter()
            .position(|l| l == "Exit App")
            .expect("Exit App item");
        assert!(
            exit_at > about_at,
            "menu_footer must appear after About: {labels:?}"
        );
        custom.press("Exit App");
        assert_eq!(custom.with(|w| w.app().custom_quits), 1);
    }

    #[test]
    fn narrow_body_list_detail_page_keeps_custom_menu_footer() {
        struct NarrowListApp {
            exits: usize,
        }
        impl App for NarrowListApp {
            type Message = ();
            fn update(&mut self, (): ()) {
                self.exits += 1;
            }
            fn body(&self, _: &Context) -> Body<()> {
                Body::list(
                    label("List"),
                    Some(Page::new(label("Detail")).title("Detail")),
                    (),
                )
                .menu_footer(vec![crate::MenuItem::new("Exit App", ()).destructive()])
            }
        }
        let mut driver = Driver::new(|sender| {
            Windowed::new(
                &sender,
                None,
                Made {
                    options: WindowOptions::default(),
                    about: About::default(),
                    shortcuts: Vec::new(),
                    keeps_running: true,
                },
                |_| NarrowListApp { exits: 0 },
            )
        });
        driver.resize(400.0, 600.0);
        driver.press("Window Menu");
        let labels = driver.texts();
        assert!(
            labels.iter().any(|l| l == "Exit App"),
            "narrow detail page must keep custom menu_footer: {labels:?}"
        );
        driver.press("Exit App");
        assert_eq!(driver.with(|w| w.app().exits), 1);
    }

    struct GeometryApp {
        changes: Vec<WindowGeometry>,
    }

    impl App for GeometryApp {
        type Message = WindowGeometry;

        fn update(&mut self, geometry: WindowGeometry) {
            self.changes.push(geometry);
        }

        fn body(&self, _: &Context) -> Body<WindowGeometry> {
            Body::page(Page::new(label("Tracked"))).on_window_change(|geo| geo)
        }
    }

    #[test]
    fn body_on_window_change_reports_size_and_state_without_duplicates() {
        let mut driver = crate::testing::AppDriver::new(|_| GeometryApp {
            changes: Vec::new(),
        });
        assert_eq!(driver.with(|app| app.changes.len()), 1);
        assert_eq!(
            driver.with(|app| (app.changes[0].width, app.changes[0].height)),
            (800.0, 600.0)
        );

        // Same state again does not emit a duplicate message.
        driver.set_window_state(WindowState::default());
        assert_eq!(driver.with(|app| app.changes.len()), 1);

        // Maximizing emits a change with maximized = true.
        driver.set_window_state(WindowState {
            maximized: true,
            ..WindowState::default()
        });
        assert_eq!(driver.with(|app| app.changes.len()), 2);
        assert!(driver.with(|app| app.changes[1].state.maximized));

        // Resizing emits updated dimensions.
        driver.resize(1024.0, 720.0);
        assert_eq!(driver.with(|app| app.changes.len()), 3);
        assert_eq!(
            driver.with(|app| (app.changes[2].width, app.changes[2].height)),
            (1024.0, 720.0)
        );
    }

    #[test]
    fn batched_state_and_size_events_emit_one_combined_geometry() {
        let mut driver = Driver::new(|sender| {
            Windowed::new(
                &sender,
                None,
                Made {
                    options: WindowOptions::default(),
                    about: About::default(),
                    shortcuts: Vec::new(),
                    keeps_running: false,
                },
                |_| GeometryApp {
                    changes: Vec::new(),
                },
            )
        });
        assert_eq!(driver.with(|w| w.app().changes.len()), 1);

        driver.with(|w| {
            w.send_window_message(AppWindowMessage::State(WindowState {
                maximized: true,
                ..WindowState::default()
            }));
            w.send_window_message(AppWindowMessage::Sized(1920.0, 1080.0));
        });
        driver.settle();

        assert_eq!(
            driver.with(|w| w.app().changes.len()),
            2,
            "batched State + Sized must emit one combined geometry instead of an intermediate pair"
        );
        let latest = driver.with(|w| w.app().changes.last().expect("latest geometry").clone());
        assert_eq!((latest.width, latest.height), (1920.0, 1080.0));
        assert!(latest.state.maximized);
    }

    #[test]
    fn output_and_transform_changes_notify_on_window_change() {
        let mut driver = Driver::new(|sender| {
            Windowed::new(
                &sender,
                None,
                Made {
                    options: WindowOptions::default(),
                    about: About::default(),
                    shortcuts: Vec::new(),
                    keeps_running: false,
                },
                |_| GeometryApp {
                    changes: Vec::new(),
                },
            )
        });
        assert_eq!(driver.with(|w| w.app().changes.len()), 1);
        assert!(driver.with(|w| w.app().changes[0].output.is_none()));

        let panel = crate::Output {
            name: "DSI-1".to_owned(),
            description: String::new(),
            x: 0,
            y: 0,
            width: 1440,
            height: 900,
            transform: crate::Transform::_270,
            mode: Some((1800, 2880)),
        };
        driver.with(|w| w.send_window_message(AppWindowMessage::Output(Some(panel.clone()))));
        driver.settle();
        assert_eq!(driver.with(|w| w.app().changes.len()), 2);
        assert_eq!(
            driver.with(|w| w.app().changes[1].output.clone()),
            Some(panel.clone())
        );

        let rotated = crate::Output {
            transform: crate::Transform::Normal,
            width: 900,
            height: 1440,
            ..panel
        };
        driver.with(|w| w.send_window_message(AppWindowMessage::Output(Some(rotated.clone()))));
        driver.settle();
        assert_eq!(driver.with(|w| w.app().changes.len()), 3);
        assert_eq!(
            driver.with(|w| w.app().changes[2].output.clone()),
            Some(rotated)
        );
    }

    #[test]
    fn app_choices_re_evaluated_after_update() {
        struct SchemeApp {
            dark: bool,
        }

        impl App for SchemeApp {
            type Message = bool;

            fn update(&mut self, dark: bool) {
                self.dark = dark;
            }

            fn choices(&self, session: Choices) -> Choices {
                Choices {
                    scheme: if self.dark {
                        meridian_style::Scheme::Dark
                    } else {
                        meridian_style::Scheme::Light
                    },
                    ..session
                }
            }

            fn body(&self, cx: &Context) -> Body<bool> {
                let text = match cx.style.scheme {
                    meridian_style::Scheme::Dark => "scheme-dark",
                    meridian_style::Scheme::Light => "scheme-light",
                };
                Body::page(Page::new(label(text)))
            }
        }

        let mut driver = crate::testing::AppDriver::new(|_| SchemeApp { dark: false });
        assert!(driver.shows("scheme-light"));
        driver.send(true);
        assert!(driver.shows("scheme-dark"));
        driver.send(false);
        assert!(driver.shows("scheme-light"));
    }

    struct PortalGuard(Rc<Cell<bool>>);

    impl Drop for PortalGuard {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    struct HideableApp {
        shown: bool,
        extra: bool,
    }

    impl App for HideableApp {
        type Message = bool;

        fn update(&mut self, shown: bool) {
            self.shown = shown;
        }

        fn body(&self, _: &Context) -> Body<bool> {
            Body::page(Page::new(label("Main")))
        }

        fn windows(&self, _: &Context) -> Vec<ExtraWindow<bool>> {
            if !self.extra {
                return Vec::new();
            }
            vec![ExtraWindow::new(
                "extra",
                "Extra",
                Body::page(Page::new(label("Extra body"))),
            )]
        }

        fn shows(&self) -> bool {
            self.shown
        }
    }

    #[test]
    fn hiding_main_window_clears_portal_parent() {
        let mut driver = Driver::new(|sender| {
            Windowed::new(
                &sender,
                None,
                Made {
                    options: WindowOptions::default(),
                    about: About::default(),
                    shortcuts: Vec::new(),
                    keeps_running: true,
                },
                |_| HideableApp {
                    shown: true,
                    extra: false,
                },
            )
        });
        assert!(driver.shows("Main"));

        let dropped = Rc::new(Cell::new(false));
        let guard = PortalGuard(Rc::clone(&dropped));
        portal::over(move || {
            let _ = &guard;
            None
        });

        driver.send(false);
        assert!(!driver.shows("Main"));
        assert!(
            dropped.get(),
            "hiding the main window must clear the portal parent exporter"
        );
    }

    #[test]
    fn closing_main_window_with_extra_window_clears_portal_parent() {
        let mut driver = Driver::new(|sender| {
            Windowed::new(
                &sender,
                None,
                Made {
                    options: WindowOptions::default(),
                    about: About::default(),
                    shortcuts: Vec::new(),
                    keeps_running: false,
                },
                |_| HideableApp {
                    shown: true,
                    extra: true,
                },
            )
        });
        assert!(driver.shows("Main"));
        assert!(driver.shows("Extra body"));

        let dropped = Rc::new(Cell::new(false));
        let guard = PortalGuard(Rc::clone(&dropped));
        portal::over(move || {
            let _ = &guard;
            None
        });

        driver.with(|windowed| {
            windowed
                .chrome_queue
                .borrow_mut()
                .push(ChromeEvent::CloseMain);
        });
        driver.settle();
        assert!(!driver.shows("Main"));
        assert!(driver.shows("Extra body"));
        assert!(
            dropped.get(),
            "closing the main window must clear the portal parent exporter"
        );
    }
}
