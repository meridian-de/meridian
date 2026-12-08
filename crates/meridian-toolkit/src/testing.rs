//! Driving an app or a component inside a test, with no compositor and no
//! GPU: its views are described, laid out and read as assistive
//! technologies read them, and pressed and typed into as they act on
//! them, so a test finds what it presses by its role and name or the text
//! it shows:
//!
//! ```ignore
//! let mut counter = AppDriver::new(|_| Counter::default());
//! counter.press("Add One");
//! assert!(counter.shows("1"));
//! assert_eq!(counter.with(|counter| counter.count), 1);
//! ```
//!
//! The driver runs the thread's loop as it settles, so timers, tasks and
//! subscriptions run as they do in a program. Nothing is drawn: pictures
//! and glyphs are only measured.

use std::{
    cell::{Cell, RefCell},
    ops::{Deref, DerefMut},
    rc::Rc,
    time::{Duration, Instant},
};

use accesskit::{Action, ActionData, ActionRequest, Node as Described, NodeId as AccessId, TreeId};
use meridian_style::{Choices, Style};
use meridian_text::Typesetter;

use crate::{
    about::About,
    access::{self, Asked, Role},
    app::{Component, Context},
    clipboard::{ClipboardFiles, ClipboardImage},
    draw::{Ids, unseen},
    sender::{Command, Sender, Wake},
    subscription::Subscribed,
    surface::WindowOptions,
    tree::{Node, Place},
    view::{DragData, DropData, DropEvent, DropPhase, Key, Placed},
    windowed::{App, Made, Windowed},
};

/// How long [`Driver::run_until`] waits before the test fails.
const PATIENCE: Duration = Duration::from_secs(5);
const ROOM: (f32, f32) = (800.0, 600.0);
/// How many rounds of updates telling more a settling takes at most.
const ROUNDS: usize = 1000;

/// A component run inside a test.
pub struct Driver<C: Component> {
    looping: meridian_loop::Loop,
    component: C,
    inbox: Rc<RefCell<Vec<C::Message>>>,
    sender: Sender<C::Message>,
    _woken: Rc<Unwoken>,
    style: Style,
    typesetter: Typesetter,
    surfaces: Vec<Laid<C::Message>>,
    subscribed: Subscribed,
    described: bool,
    opened: Vec<String>,
    opened_in: Vec<(String, String)>,
    opens_nothing: bool,
    fullscreen: Option<bool>,
    quit_requested: Rc<Cell<bool>>,
    clipboard_text: Option<String>,
    clipboard_image: Option<ClipboardImage>,
    clipboard_files: Option<ClipboardFiles>,
}

struct Laid<M> {
    key: Key,
    size: (f32, f32),
    title: Option<String>,
    root: Node<M>,
    ids: Ids,
}

/// Settling is what the driver does after each message, so nothing waits
/// to be woken.
struct Unwoken;

impl Wake for Unwoken {
    fn wake(self: Rc<Self>) {}
}

impl<C: Component + 'static> Driver<C> {
    /// Runs the component `build` makes, given what tells it messages,
    /// on a loop made for the thread, settled once described.
    ///
    /// # Panics
    ///
    /// The thread's loop cannot be made.
    pub fn new(build: impl FnOnce(Sender<C::Message>) -> C) -> Self {
        let looping = meridian_loop::Loop::new().expect("a loop for the test");
        let inbox = Rc::new(RefCell::new(Vec::new()));
        let woken = Rc::new(Unwoken);
        let weak = Rc::downgrade(&woken);
        let sender = Sender::new(Rc::clone(&inbox), weak);
        let quit_requested = Rc::new(Cell::new(false));
        let quit_flag = Rc::clone(&quit_requested);
        sender.asks().quit.replace(Some(Rc::new(move || {
            quit_flag.set(true);
        })));
        let component = build(sender.clone());
        let style = Style::new(component.choices(Choices::default()));
        let mut driver = Self {
            looping,
            component,
            inbox,
            sender,
            _woken: woken,
            style,
            typesetter: Typesetter::default(),
            surfaces: Vec::new(),
            subscribed: Subscribed::new(),
            described: false,
            opened: Vec::new(),
            opened_in: Vec::new(),
            fullscreen: None,
            opens_nothing: false,
            quit_requested,
            clipboard_text: None,
            clipboard_image: None,
            clipboard_files: None,
        };
        driver.settle();
        driver
    }

    /// Tells the component `message`, and settles.
    pub fn send(&mut self, message: C::Message) {
        self.inbox.borrow_mut().push(message);
        self.settle();
    }

    /// What `read` makes of the component as it is.
    pub fn with<R>(&self, read: impl FnOnce(&C) -> R) -> R {
        read(&self.component)
    }

    /// What tells the component messages.
    pub fn sender(&self) -> Sender<C::Message> {
        self.sender.clone()
    }

    /// Runs what is ready on the loop and tells the component what came
    /// of it, describing it again, until nothing more comes.
    ///
    /// # Panics
    ///
    /// Each update tells the component more, without end.
    pub fn settle(&mut self) {
        for _ in 0..ROUNDS {
            let _ = self.looping.settle();
            let messages = std::mem::take(&mut *self.inbox.borrow_mut());
            let mut changed = self.component.poll_internal();
            let had_messages = !messages.is_empty();
            for message in messages {
                changed |= self.component.update_changed(message);
            }
            changed |= self.component.poll_internal();
            if changed || !self.described {
                self.describe();
            } else if !had_messages {
                return;
            }
        }
        panic!("the component never settles: each of its updates tells it more");
    }

    /// Waits on the loop until `done`, settling as things come: for work
    /// the component runs on the loop or a thread.
    ///
    /// # Panics
    ///
    /// Five seconds go by first.
    pub fn run_until(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) {
        let until = Instant::now() + PATIENCE;
        loop {
            self.settle();
            if done(self) {
                return;
            }
            assert!(Instant::now() < until, "timed out waiting for {what}");
            self.wait();
        }
    }

    fn wait(&mut self) {
        let _ = self.looping.turn(Some(Duration::from_millis(10)));
    }

    /// Presses the one view called `name` that can be pressed, as a
    /// button or a switch, and settles.
    ///
    /// # Panics
    ///
    /// No view, or more than one, is called so and can be pressed.
    pub fn press(&mut self, name: &str) {
        self.act(name, None, Action::Click, None);
    }

    /// Presses the one view of `role` called `name`, and settles.
    ///
    /// # Panics
    ///
    /// No view of `role`, or more than one, is called so.
    pub fn press_as(&mut self, role: Role, name: &str) {
        self.act(name, Some(role), Action::Click, None);
    }

    /// Carries the files at `uris` from another program over the one view
    /// called `name` and lets go of them there with no keys held, and
    /// settles. The view is told of the drop only if it takes them while
    /// they are over it.
    ///
    /// # Panics
    ///
    /// No view, or more than one, is called so.
    pub fn drop_files(&mut self, name: &str, uris: &[&str]) {
        let uris = uris.iter().map(|&uri| uri.to_owned()).collect();
        self.carry(name, &DragData::Files, DropData::Files(uris), (0.5, 0.5));
    }

    /// Carries `text` from a view of this program's over the one view
    /// called `name` and lets go of it at `within` there, as shares of
    /// its width and height from its top left, as [`Driver::drop_files`]
    /// carries files.
    ///
    /// # Panics
    ///
    /// No view, or more than one, is called so.
    pub fn drop_text(&mut self, name: &str, text: &str, within: (f32, f32)) {
        let carried = DragData::Text(Some(text.to_owned()));
        self.carry(name, &carried, DropData::Text(text.to_owned()), within);
    }

    fn carry(&mut self, name: &str, carried: &DragData, dropped: DropData, within: (f32, f32)) {
        let (at, target, _) = self.only(name, None, None);
        let laid = &self.surfaces[at];
        let Some(view) = access::view_of(&laid.root, target) else {
            return;
        };
        let Some(taker) = view.handlers.get().and_then(|h| h.carried.clone()) else {
            return;
        };
        let (x, y) = (
            view.place.x + view.place.width * within.0,
            view.place.y + view.place.height * within.1,
        );
        let action = view.handlers.drop_action().unwrap_or_default();
        let place = Placed {
            x: view.place.x,
            y: view.place.y,
            width: view.place.width,
            height: view.place.height,
        };
        let event = |phase| DropEvent {
            carried: carried.clone(),
            phase,
            action,
            x,
            y,
            place,
        };
        let Some(over) = taker(event(DropPhase::Over)) else {
            return;
        };
        let dropped = taker(event(DropPhase::Dropped(dropped)));
        self.inbox
            .borrow_mut()
            .extend([Some(over), dropped].into_iter().flatten());
        self.settle();
    }

    /// Gives the one field called `name` the text `text` in place of what
    /// it holds, as typing it does, and settles. A field is called by its
    /// row's title, else by what it asks for while empty.
    ///
    /// # Panics
    ///
    /// No field, or more than one, is called so.
    pub fn type_into(&mut self, name: &str, text: &str) {
        let data = ActionData::Value(text.into());
        self.act(name, None, Action::SetValue, Some(data));
    }

    /// Whether a view shows `text`, or is called it.
    pub fn shows(&self, text: &str) -> bool {
        self.described().any(|(_, _, described)| {
            described.value() == Some(text) || described.label() == Some(text)
        })
    }

    /// The text the views show, in order.
    pub fn texts(&self) -> Vec<String> {
        self.described()
            .filter(|(_, _, described)| described.role() == accesskit::Role::Label)
            .filter_map(|(_, _, described)| described.value().map(str::to_owned))
            .collect()
    }

    /// What the one view called `name` holds or shows: a field's text, a
    /// row's value.
    ///
    /// # Panics
    ///
    /// No view, or more than one, is called so.
    pub fn value_of(&self, name: &str) -> Option<String> {
        let (_, _, described) = self.only(name, None, None);
        described.value().map(str::to_owned)
    }

    /// The links and files the component asked to open, in order.
    pub fn opened(&self) -> &[String] {
        &self.opened
    }

    /// The links and files the component asked to open in an app it
    /// chose, each with that app's id, in order.
    pub fn opened_in(&self) -> &[(String, String)] {
        &self.opened_in
    }

    /// Whether the component last asked for its window to cover the
    /// screen, or to no longer; none when it never asked.
    pub fn fullscreen_asked(&self) -> Option<bool> {
        self.fullscreen
    }

    /// Whether the component called [`Sender::quit`].
    pub fn quit_requested(&self) -> bool {
        self.quit_requested.get()
    }

    /// Opens none of what the component asks to open from here on, as a
    /// session with no app for it, so that what tells so can be tested.
    pub fn open_nothing(&mut self) {
        self.opens_nothing = true;
    }

    /// Returns the last text copied via [`Sender::copy_text`] or seeded via
    /// [`Self::set_clipboard_text`].
    pub fn clipboard_text(&self) -> Option<&str> {
        self.clipboard_text.as_deref()
    }

    /// Seeds plain text on the test clipboard for [`Sender::read_clipboard_text`].
    pub fn set_clipboard_text(&mut self, text: Option<impl Into<String>>) {
        self.clipboard_text = text.map(Into::into);
    }

    /// Seeds an image on the test clipboard for [`Sender::read_clipboard_image`].
    pub fn set_clipboard_image(&mut self, image: Option<ClipboardImage>) {
        self.clipboard_image = image;
    }

    /// Seeds file URIs on the test clipboard for [`Sender::read_clipboard_files`].
    pub fn set_clipboard_files(&mut self, files: Option<ClipboardFiles>) {
        self.clipboard_files = files;
    }

    /// Opens the node-owned context menu attached to the view called `name`,
    /// or its nearest enclosing view with one, and lays it out so its items
    /// can be queried and pressed.
    ///
    /// # Panics
    ///
    /// No view, or more than one, is called `name`, or none has a context menu.
    pub fn open_context_menu(&mut self, name: &str) {
        let (at, target, _) = self.only(name, None, None);
        let Some(id) =
            access::view_of(&self.surfaces[at].root, target).and_then(crate::input::id_of)
        else {
            panic!("view {name:?} has no canvas id");
        };
        assert!(
            self.surfaces[at].root.open_context_menu(
                crate::input::ContextMenuOpen {
                    id,
                    local: (0.0, 0.0),
                    keyed: true,
                    touch: None,
                },
                false,
            ),
            "view {name:?} has no context menu"
        );
        self.relayout(at);
    }

    fn relayout(&mut self, at: usize) {
        let laid = &mut self.surfaces[at];
        let (width, height) = laid.size;
        laid.root.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            &mut self.typesetter,
        );
        unseen(&mut laid.root, &mut self.typesetter, &mut laid.ids);
        layout_popovers(&mut laid.root, &mut self.typesetter, &mut laid.ids);
    }

    /// Lays each surface out at `width` by `height`, as a window resized
    /// is, and settles.
    pub fn resize(&mut self, width: f32, height: f32) {
        for laid in &mut self.surfaces {
            laid.size = (width, height);
        }
        self.described = false;
        self.settle();
    }

    fn described(&self) -> impl Iterator<Item = (usize, AccessId, Described)> + '_ {
        self.surfaces.iter().enumerate().flat_map(|(at, laid)| {
            let update = access::tree(&laid.root, (Role::Window, ""), None, &[]);
            update
                .nodes
                .into_iter()
                .map(move |(id, described)| (at, id, described))
        })
    }

    fn only(
        &self,
        name: &str,
        role: Option<Role>,
        action: Option<Action>,
    ) -> (usize, AccessId, Described) {
        let mut found: Vec<_> = self
            .described()
            .filter(|(_, _, described)| described.label() == Some(name))
            .filter(|(_, _, described)| role.is_none_or(|role| described.role() == role.kind()))
            .filter(|(_, _, described)| {
                action.is_none_or(|action| described.supports_action(action))
            })
            .collect();
        match found.len() {
            1 => found.remove(0),
            0 => panic!(
                "no view called {name:?}{}; the views called something: {:?}",
                action.map_or(String::new(), |action| format!(" that takes {action:?}")),
                self.described()
                    .filter_map(|(_, _, described)| described.label().map(str::to_owned))
                    .collect::<Vec<_>>()
            ),
            many => panic!("{many} views called {name:?}: tell them apart with press_as"),
        }
    }

    fn act(&mut self, name: &str, role: Option<Role>, action: Action, data: Option<ActionData>) {
        let (at, target, _) = self.only(name, role, Some(action));
        let request = ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node: target,
            data,
        };
        let laid = &mut self.surfaces[at];
        let mut told = Vec::new();
        match access::act(&laid.root, &request) {
            Some(Asked::Told(messages)) => told.extend(messages),
            Some(Asked::Ran) => self.described = false,
            Some(Asked::PickedRan(anchor)) => {
                if let Some(node) = crate::app::anchor_of(&mut laid.root, anchor) {
                    node.close_popover(&mut told);
                }
                self.described = false;
            }
            Some(Asked::Open(id, pressed)) => {
                told.extend(pressed);
                laid.root.open_popover(id, false);
                self.relayout(at);
                self.described = false;
            }
            Some(Asked::Switch(id, page)) => {
                laid.root.switch_stack(id, page);
                self.relayout(at);
            }
            Some(Asked::ToggleReveal(id)) => {
                laid.root.toggle_reveal(id);
                self.relayout(at);
            }
            Some(Asked::ToggleExpand(id)) => {
                laid.root.toggle_expand(id);
                self.relayout(at);
            }
            Some(Asked::Picked(message, anchor)) => {
                told.push(message);
                if let Some(node) = crate::app::anchor_of(&mut laid.root, anchor) {
                    node.close_popover(&mut told);
                }
                self.described = false;
            }
            Some(Asked::Focus(_)) | None => {}
        }
        self.inbox.borrow_mut().extend(told);
        self.settle();
    }

    fn describe(&mut self) {
        self.described = true;
        self.style = Style::new(self.component.choices(Choices::default()));
        let cx = Context::of(&self.style);
        let surfaces = self.component.view(&cx);
        let mut laid_out = Vec::with_capacity(surfaces.len());
        for surface in surfaces {
            let crate::app::LaidSurface {
                key,
                size,
                title,
                view,
            } = surface.laid_out(&self.style);
            let mut laid = if let Some(at) = self.surfaces.iter().position(|laid| laid.key == key) {
                let mut laid = self.surfaces.swap_remove(at);
                laid.title = title;
                laid.root.update(view, &mut Vec::new());
                laid
            } else {
                let root = Node::new(view);
                Laid {
                    key,
                    size: size.unwrap_or(ROOM),
                    title,
                    root,
                    ids: Ids::default(),
                }
            };
            let (width, height) = laid.size;
            laid.root.allocate_root(
                Place {
                    x: 0.0,
                    y: 0.0,
                    width,
                    height,
                },
                &mut self.typesetter,
            );
            unseen(&mut laid.root, &mut self.typesetter, &mut laid.ids);
            layout_popovers(&mut laid.root, &mut self.typesetter, &mut laid.ids);
            let mut told = Vec::new();
            laid.root.tell_laid_out(&mut told);
            self.inbox.borrow_mut().extend(told);
            laid_out.push(laid);
        }
        self.surfaces = laid_out;
        let listed = self.component.subscriptions(&cx);
        self.subscribed.follow(listed, &self.sender);
        let commands = std::mem::take(&mut *self.sender.asks().commands.borrow_mut());
        for command in commands {
            match command {
                Command::Focus(key, typing) => {
                    for laid in &mut self.surfaces {
                        laid.root.ask_focus_keyed(key, typing);
                    }
                }
                Command::Reveal(key, centered) => {
                    for laid in &mut self.surfaces {
                        laid.root.reveal_keyed(key, centered);
                    }
                }
                Command::Open(uri) => {
                    let not_opened = self.sender.asks().not_opened.borrow().clone();
                    if let Some(not_opened) = not_opened.filter(|_| self.opens_nothing) {
                        not_opened(uri.clone());
                    }
                    self.opened.push(uri);
                }
                Command::OpenIn(app_id, uri) => {
                    let not_opened = self.sender.asks().not_opened.borrow().clone();
                    if let Some(not_opened) = not_opened.filter(|_| self.opens_nothing) {
                        not_opened(uri.clone());
                    }
                    self.opened_in.push((app_id, uri));
                }
                // Nothing is dragged off a driven app's views.
                Command::CarryWindow(_)
                | Command::Bell
                | Command::Activate(_)
                | Command::ActivateWindow(_, _) => {}
                Command::Fullscreen(fullscreen) => self.fullscreen = Some(fullscreen),
                Command::CopyText(text) => self.clipboard_text = Some(text),
                Command::ReadClipboardText(done) => done(self.clipboard_text.clone()),
                Command::ReadClipboardImage(done) => done(self.clipboard_image.clone()),
                Command::ReadClipboardFiles(done) => done(self.clipboard_files.clone()),
            }
        }
    }
}

fn layout_popovers<M>(node: &mut Node<M>, typesetter: &mut Typesetter, ids: &mut Ids) {
    if let Some(popover) = &mut node.popover {
        let width = popover
            .root
            .measure(crate::view::Axis::Across, None, typesetter)
            .1
            .max(1.0);
        let height = popover
            .root
            .measure(crate::view::Axis::Down, Some(width), typesetter)
            .1
            .max(1.0);
        popover.root.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            typesetter,
        );
        unseen(&mut popover.root, typesetter, ids);
        layout_popovers(&mut popover.root, typesetter, ids);
    }
    for child in &mut node.children {
        layout_popovers(child, typesetter, ids);
    }
}

/// An app run inside a test in its main window, as [`Driver`] runs a
/// component: what it finds, presses and types into are in the window,
/// with the toolkit's own buttons and menu.
pub struct AppDriver<A: App>(Driver<Windowed<A>>);

impl<A: App> AppDriver<A> {
    /// Runs the app `build` makes, given what tells it messages, in a
    /// main window 800 by 600.
    pub fn new(build: impl FnOnce(Sender<A::Message>) -> A) -> Self {
        let made = Made {
            options: WindowOptions::default(),
            about: About::default(),
            shortcuts: Vec::new(),
            keeps_running: false,
        };
        Self(Driver::new(|sender| {
            Windowed::new(&sender, None, made, build)
        }))
    }

    /// What `read` makes of the app as it is.
    pub fn with<R>(&self, read: impl FnOnce(&A) -> R) -> R {
        self.0.with(|windowed| read(windowed.app()))
    }

    /// Waits on the loop until `done`, settling as things come, as
    /// [`Driver::run_until`] does.
    ///
    /// # Panics
    ///
    /// Five seconds go by first.
    pub fn run_until(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) {
        let until = Instant::now() + PATIENCE;
        loop {
            self.0.settle();
            if done(self) {
                return;
            }
            assert!(Instant::now() < until, "timed out waiting for {what}");
            self.0.wait();
        }
    }

    /// Tells the app `message`, and settles.
    pub fn send(&mut self, message: A::Message) {
        self.0.send(message);
    }

    /// Whether the app last asked for its main window to cover the screen,
    /// or to no longer; none when it never asked.
    pub fn fullscreen_asked(&self) -> Option<bool> {
        self.0.fullscreen_asked()
    }

    /// The links and files the app asked to open in an app it chose, each
    /// with that app's id, in order.
    pub fn opened_in(&self) -> &[(String, String)] {
        self.0.opened_in()
    }

    /// Tells the app's window that its compositor state changed, and settles.
    pub fn set_window_state(&mut self, state: crate::WindowState) {
        self.0
            .component
            .send_window_message(crate::AppWindowMessage::State(state));
        self.0.settle();
    }

    /// How many windows the app currently shows.
    pub fn window_count(&self) -> usize {
        self.0.surfaces.len()
    }

    /// Whether the app called [`Sender::quit`].
    pub fn quit_requested(&self) -> bool {
        self.0.quit_requested.get()
    }

    /// Title of the main window, if open.
    pub fn window_title(&self) -> Option<&str> {
        self.0
            .surfaces
            .first()
            .and_then(|surface| surface.title.as_deref())
    }

    /// Whether the app closed its window.
    pub fn closed(&self) -> bool {
        self.0.surfaces.is_empty()
    }
}

impl<A: App> Deref for AppDriver<A> {
    type Target = Driver<Windowed<A>>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<A: App> DerefMut for AppDriver<A> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::Driver;
    use crate::{
        Component, Context, Surface, View, WidgetLayout, WindowOptions, empty, sender::Sender,
        window,
    };

    #[derive(Debug, Clone, PartialEq)]
    enum Msg {
        PlacedReturned,
        PlacedSent(f32),
        SizedSent(f32, f32),
        LeftOutSent(Vec<usize>),
    }

    struct LayoutSender {
        sender: Sender<Msg>,
        received: Vec<Msg>,
    }

    impl Component for LayoutSender {
        type Message = Msg;

        fn update(&mut self, message: Msg) {
            self.received.push(message);
        }

        fn view(&self, _: &Context) -> Vec<Surface<Msg>> {
            let placed_sender = self.sender.clone();
            let sized_sender = self.sender.clone();
            let left_out_sender = self.sender.clone();
            let mut content: View<Msg> = crate::row![
                empty::<Msg>().min_size(100.0, 20.0),
                empty::<Msg>().min_size(100.0, 20.0).overflow_priority(1),
            ]
            .leave_out_overflow()
            .on_placed(|_| Msg::PlacedReturned)
            .into();
            content = content
                .on_placed_run(move |place| placed_sender.send(Msg::PlacedSent(place.width)));
            content.run_mut().sized = Some(Rc::new(move |width, height| {
                sized_sender.send(Msg::SizedSent(width, height));
            }));
            content.run_mut().left_out = Some(Rc::new(move |left| {
                left_out_sender.send(Msg::LeftOutSent(left));
            }));
            vec![window(
                "main",
                WindowOptions {
                    size: (120, 40),
                    ..WindowOptions::default()
                },
                content,
            )]
        }
    }

    #[test]
    fn layout_callbacks_can_send_messages_during_describe() {
        let driver = Driver::new(|sender| LayoutSender {
            sender,
            received: Vec::new(),
        });
        driver.with(|component| {
            assert!(component.received.contains(&Msg::PlacedReturned));
            assert!(component.received.contains(&Msg::PlacedSent(120.0)));
            assert!(component.received.contains(&Msg::SizedSent(120.0, 40.0)));
            assert!(component.received.contains(&Msg::LeftOutSent(vec![1])));
        });
    }
}
