//! Driving an app or a component inside a test, with no compositor and no
//! GPU: its views are described, laid out and read as assistive
//! technologies read them, and pressed and typed into as they act on
//! them, so a test finds what it presses by its role and name or the text
//! it shows:
//!
//! ```
//! use meridian_toolkit::{prelude::*, testing::AppDriver};
//!
//! #[derive(Default)]
//! struct Counter {
//!     count: u32,
//! }
//!
//! impl App for Counter {
//!     type Message = ();
//!
//!     fn update(&mut self, (): ()) {
//!         self.count += 1;
//!     }
//!
//!     fn body(&self, _: &Context) -> Body<()> {
//!         Body::page(
//!             Page::new(col![
//!                 label(self.count.to_string()),
//!                 button("Add One").on_press(()),
//!             ])
//!             .title("Counter"),
//!         )
//!     }
//! }
//!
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
    fmt::Write as _,
    hash::Hash,
    ops::{Deref, DerefMut},
    rc::Rc,
    time::{Duration, Instant},
};

use accesskit::{Action, ActionData, ActionRequest, Node as Described, NodeId as AccessId, TreeId};
use meridian_style::{Choices, Style};
use meridian_text::Typesetter;
use xkbcommon::xkb;

use crate::{
    about::About,
    access::{self, Asked, Role},
    app::{Component, Context},
    app_window::AppWindowMessage,
    clipboard::{ClipboardFiles, ClipboardImage},
    draw::{Ids, unseen},
    focus::{Clip, Focus},
    sender::{Command, Sender, Wake},
    subscription::Subscribed,
    surface::WindowOptions,
    tree::{Node, Place, Shown},
    view::{
        DragData, DropData, DropEvent, DropPhase, Key, Keystroke, Keysym, Modifiers, Placed,
        ScrollBounds,
    },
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
    default_size: (f32, f32),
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
    focus: Focus,
    popover_focus: Option<(meridian_canvas::NodeId, Focus)>,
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
        Self::with_size(ROOM.0, ROOM.1, build)
    }

    /// Runs the component `build` makes in surfaces defaulting to `width` by
    /// `height` logical pixels, settled once described.
    ///
    /// # Panics
    ///
    /// The thread's loop cannot be made.
    pub fn with_size(width: f32, height: f32, build: impl FnOnce(Sender<C::Message>) -> C) -> Self {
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
            default_size: (width.max(1.0), height.max(1.0)),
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
            } else if !self.drain_commands() && !had_messages {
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
        self.act("press", name, None, Action::Click, None);
    }

    /// Presses the one view of `role` called `name`, and settles.
    ///
    /// # Panics
    ///
    /// No view of `role`, or more than one, is called so.
    pub fn press_as(&mut self, role: Role, name: &str) {
        self.act("press_as", name, Some(role), Action::Click, None);
    }

    /// Presses the `index`-th (0-based) pressable view called `name`, and
    /// settles.
    ///
    /// # Panics
    ///
    /// Fewer than `index + 1` pressable views are called `name`.
    pub fn press_nth(&mut self, name: &str, index: usize) {
        let (at, target, _) = self.nth("press_nth", name, index, Action::Click);
        self.dispatch_action(at, target, Action::Click, None);
    }

    /// Presses the one pressable view keyed `key` (or inside a subtree keyed
    /// `key`), and settles.
    ///
    /// # Panics
    ///
    /// No pressable view, or more than one, matches `key`.
    pub fn press_key(&mut self, key: impl Hash) {
        let (at, target, _) = self.by_key("press_key", Key::of(key), Action::Click);
        self.dispatch_action(at, target, Action::Click, None);
    }

    /// Carries the files at `uris` from another program over the one view
    /// called `name` and lets go of them there with no keys held, and
    /// settles.
    ///
    /// # Panics
    ///
    /// No view, or more than one, is called `name`, or the target does not
    /// handle or accept the drop.
    pub fn drop_files(&mut self, name: &str, uris: &[&str]) {
        let uris = uris.iter().map(|&uri| uri.to_owned()).collect();
        self.carry(
            "drop_files",
            name,
            &DragData::Files,
            DropData::Files(uris),
            (0.5, 0.5),
        );
    }

    /// Carries `text` from a view of this program's over the one view
    /// called `name` and lets go of it at `within` there, as shares of
    /// its width and height from its top left, as [`Driver::drop_files`]
    /// carries files.
    ///
    /// # Panics
    ///
    /// No view, or more than one, is called `name`, or the target does not
    /// handle or accept the drop.
    pub fn drop_text(&mut self, name: &str, text: &str, within: (f32, f32)) {
        let carried = DragData::Text(Some(text.to_owned()));
        self.carry(
            "drop_text",
            name,
            &carried,
            DropData::Text(text.to_owned()),
            within,
        );
    }

    fn carry(
        &mut self,
        caller: &str,
        name: &str,
        carried: &DragData,
        dropped: DropData,
        within: (f32, f32),
    ) {
        let (at, target, _) = self.only(caller, name, None, None);
        let laid = &self.surfaces[at];
        let view = access::view_of(&laid.root, target)
            .unwrap_or_else(|| panic!("{caller}: view {name:?} is not in the laid-out tree"));
        let (x, y) = (
            view.place.x + view.place.width * within.0,
            view.place.y + view.place.height * within.1,
        );
        let taker = view
            .handlers
            .get()
            .and_then(|h| h.carried.clone())
            .unwrap_or_else(|| {
                panic!(
                    "{caller}: view {name:?} at ({x:.1}, {y:.1}) has no drop handler (attach WidgetInput::on_drop)"
                )
            });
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
        let over = taker(event(DropPhase::Over)).unwrap_or_else(|| {
            panic!("{caller}: view {name:?} at ({x:.1}, {y:.1}) rejected the drop on hover")
        });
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
        self.act("type_into", name, None, Action::SetValue, Some(data));
    }

    /// Sets the text of the `index`-th (0-based) field called `name`, and
    /// settles.
    ///
    /// # Panics
    ///
    /// Fewer than `index + 1` fields are called `name`.
    pub fn type_into_nth(&mut self, name: &str, index: usize, text: &str) {
        let (at, target, _) = self.nth("type_into_nth", name, index, Action::SetValue);
        let data = ActionData::Value(text.into());
        self.dispatch_action(at, target, Action::SetValue, Some(data));
    }

    /// Sets the text of the one field keyed `key` (or inside a subtree keyed
    /// `key`), and settles.
    ///
    /// # Panics
    ///
    /// No field, or more than one, matches `key`.
    pub fn type_into_key(&mut self, key: impl Hash, text: &str) {
        let (at, target, _) = self.by_key("type_into_key", Key::of(key), Action::SetValue);
        let data = ActionData::Value(text.into());
        self.dispatch_action(at, target, Action::SetValue, Some(data));
    }

    /// Sets the numeric value of a slider or spin control called `name`, and
    /// settles.
    ///
    /// # Panics
    ///
    /// No numeric control, or more than one, is called `name`.
    pub fn set_value(&mut self, name: &str, value: f64) {
        let data = ActionData::NumericValue(value);
        self.act("set_value", name, None, Action::SetValue, Some(data));
    }

    /// Increments a slider or spin control called `name` by one step, and
    /// settles.
    ///
    /// # Panics
    ///
    /// No steppable control, or more than one, is called `name`.
    pub fn increment(&mut self, name: &str) {
        self.step_control("increment", name, Action::Increment);
    }

    /// Decrements a slider or spin control called `name` by one step, and
    /// settles.
    ///
    /// # Panics
    ///
    /// No steppable control, or more than one, is called `name`.
    pub fn decrement(&mut self, name: &str) {
        self.step_control("decrement", name, Action::Decrement);
    }

    /// Returns the numeric value reported by the view called `name`, if any.
    ///
    /// # Panics
    ///
    /// No view, or more than one, is called `name`.
    pub fn numeric_value_of(&self, name: &str) -> Option<f64> {
        let (_, _, described) = self.only("numeric_value_of", name, None, None);
        described.numeric_value()
    }

    /// Moves keyboard focus onto the view called `name`, and settles.
    ///
    /// # Panics
    ///
    /// No focusable view, or more than one, is called `name`.
    pub fn focus(&mut self, name: &str) {
        self.act("focus", name, None, Action::Focus, None);
    }

    /// Returns the accessible label (or text value) of the currently focused
    /// view on the active surface, if any.
    pub fn focused(&self) -> Option<String> {
        for laid in &self.surfaces {
            let Some(node_id) = laid.focus.focused() else {
                continue;
            };
            let focus = access::focus_of(Some(node_id), std::iter::empty());
            let update = access::tree(&laid.root, (Role::Window, ""), focus, &[]);
            if update.focus != AccessId(0)
                && let Some((_, described)) =
                    update.nodes.iter().find(|(id, _)| *id == update.focus)
            {
                return described
                    .label()
                    .or_else(|| described.value())
                    .map(str::to_owned);
            }
            for (id, described) in &update.nodes {
                if *id != AccessId(0)
                    && access::view_of(&laid.root, *id).and_then(crate::input::id_of)
                        == Some(node_id)
                {
                    return described
                        .label()
                        .or_else(|| described.value())
                        .map(str::to_owned);
                }
            }
        }
        None
    }

    /// Dispatches a keyboard shortcut or key press written in accelerator
    /// syntax (such as `"<Control>s"`, `"<Primary>n"`, `"Tab"`, or `"Escape"`)
    /// on the active surface, and settles.
    ///
    /// # Panics
    ///
    /// No surface is open, or `accelerator` is not a valid accelerator string.
    pub fn shortcut(&mut self, accelerator: &str) {
        assert!(!self.surfaces.is_empty(), "shortcut: no open surface");
        let keystroke = parse_shortcut(accelerator);
        let at = self
            .surfaces
            .iter()
            .position(|laid| laid.focus.focused().is_some())
            .unwrap_or(0);
        let mut told = Vec::new();
        let (clip, popover_changed) = {
            let laid = &mut self.surfaces[at];
            if let Some((clip, changed)) =
                popover_shortcut(laid, &keystroke, &mut self.typesetter, &mut told)
            {
                (clip, changed)
            } else {
                (
                    laid.focus
                        .key(&mut laid.root, &keystroke, &mut self.typesetter, &mut told),
                    false,
                )
            }
        };
        match clip {
            Some(Clip::Copy(text)) => self.clipboard_text = Some(text),
            Some(Clip::Paste(id)) => {
                if let Some(text) = self.clipboard_text.clone() {
                    let laid = &mut self.surfaces[at];
                    let pasted = crate::entry::Secret::from(text.as_str());
                    if let Some(anchor_id) = topmost_popover_id(&laid.root)
                        && let Some((focused_anchor, focus)) = &mut laid.popover_focus
                        && *focused_anchor == anchor_id
                        && let Some(anchor) = crate::app::anchor_of(&mut laid.root, anchor_id)
                        && let Some(popover) = &mut anchor.popover
                    {
                        focus.paste(&mut popover.root, id, &pasted, &mut told);
                    } else {
                        laid.focus.paste(&mut laid.root, id, &pasted, &mut told);
                    }
                }
            }
            None => {}
        }
        let changed = popover_changed || self.apply_focus_pressed(at);
        if changed {
            self.relayout(at);
        }
        self.inbox.borrow_mut().extend(told);
        self.settle();
    }

    /// Scrolls the first scrollable view on the active surface by `by` logical
    /// pixels (positive scrolls forward, negative scrolls back), re-lays out,
    /// and settles.
    ///
    /// # Panics
    ///
    /// No scrollable view exists in the current tree.
    pub fn scroll(&mut self, by: f32) {
        let mut told = Vec::new();
        let mut scrolled_at = None;
        for (at, laid) in self.surfaces.iter_mut().enumerate() {
            if apply_first_scroll(&mut laid.root, by, &mut told) {
                scrolled_at = Some(at);
                break;
            }
        }
        let Some(at) = scrolled_at else {
            panic!("scroll: no scrollable view in the current tree");
        };
        self.relayout(at);
        self.inbox.borrow_mut().extend(told);
        self.settle();
    }

    /// Scrolls the scrollable view associated with `name` (either `name`
    /// itself, a scrollable descendant inside it, or its nearest scrollable
    /// ancestor) by `by` logical pixels, re-lays out, and settles.
    ///
    /// # Panics
    ///
    /// No view, or more than one, is called `name`, or no scrollable view
    /// encloses or lies inside it.
    pub fn scroll_in(&mut self, name: &str, by: f32) {
        let (at, target, _) = self.only("scroll_in", name, None, None);
        let target_ptr = access::view_of(&self.surfaces[at].root, target).map_or_else(
            || panic!("scroll_in: view {name:?} is not in the laid-out tree"),
            std::ptr::from_ref,
        );
        let mut told = Vec::new();
        let ok = apply_scroll_for_target(&mut self.surfaces[at].root, target_ptr, by, &mut told);
        assert!(
            ok,
            "scroll_in: view {name:?} has no enclosing or nested scrollable view"
        );
        self.relayout(at);
        self.inbox.borrow_mut().extend(told);
        self.settle();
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
        let (_, _, described) = self.only("value_of", name, None, None);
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
        let (at, target, _) = self.only("open_context_menu", name, None, None);
        let Some(id) =
            access::view_of(&self.surfaces[at].root, target).and_then(crate::input::id_of)
        else {
            panic!("open_context_menu: view {name:?} has no canvas id");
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
            "open_context_menu: view {name:?} has no context menu"
        );
        self.relayout(at);
    }

    fn apply_focus_pressed(&mut self, at: usize) -> bool {
        let laid = &mut self.surfaces[at];
        let mut any = false;
        for id in std::mem::take(&mut laid.focus.pressed.opened) {
            any |= laid.root.open_popover(id, true);
        }
        for (id, page) in std::mem::take(&mut laid.focus.pressed.switches) {
            any |= laid.root.switch_stack(id, page);
        }
        for id in std::mem::take(&mut laid.focus.pressed.toggles_reveal) {
            any |= laid.root.toggle_reveal(id);
        }
        for id in std::mem::take(&mut laid.focus.pressed.toggles_expand) {
            any |= laid.root.toggle_expand(id);
        }
        for menu in std::mem::take(&mut laid.focus.pressed.context_menus) {
            any |= laid.root.open_context_menu(menu, false);
        }
        any
    }

    fn relayout(&mut self, at: usize) {
        let laid = &mut self.surfaces[at];
        let (width, height) = laid.size;
        laid.focus.allocate(
            &mut laid.root,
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
        let mut focus_told = Vec::new();
        laid.focus.tell(&mut laid.root, &mut focus_told);
        laid.focus.mark(&mut laid.root);
        sync_popover_focus(laid, &mut focus_told);
        self.inbox.borrow_mut().extend(focus_told);
    }

    /// Lays each surface out at `width` by `height`, as a window resized
    /// is, and settles.
    pub fn resize(&mut self, width: f32, height: f32) {
        self.default_size = (width.max(1.0), height.max(1.0));
        for laid in &mut self.surfaces {
            laid.size = self.default_size;
        }
        self.described = false;
        self.settle();
    }

    fn described(&self) -> impl Iterator<Item = (usize, AccessId, Described)> + '_ {
        self.surfaces.iter().enumerate().flat_map(|(at, laid)| {
            let focus = access::focus_of(laid.focus.focused(), std::iter::empty());
            let update = access::tree(&laid.root, (Role::Window, ""), focus, &[]);
            update
                .nodes
                .into_iter()
                .map(move |(id, described)| (at, id, described))
        })
    }

    fn matching(
        &self,
        name: &str,
        role: Option<Role>,
        action: Option<Action>,
    ) -> Vec<(usize, AccessId, Described)> {
        let matches_role_action = |described: &Described| {
            role.is_none_or(|role| described.role() == role.kind())
                && action.is_none_or(|action| described.supports_action(action))
        };
        let by_label: Vec<_> = self
            .described()
            .filter(|(_, _, described)| {
                described.label() == Some(name) && matches_role_action(described)
            })
            .collect();
        if !by_label.is_empty() {
            return by_label;
        }
        self.described()
            .filter(|(_, _, described)| {
                described.label().is_none()
                    && described.value() == Some(name)
                    && matches_role_action(described)
            })
            .collect()
    }

    fn step_control(&mut self, caller: &str, name: &str, action: Action) {
        let mut found = self.matching(name, None, Some(action));
        if found.len() == 1 {
            let (at, target, _) = found.remove(0);
            self.dispatch_action(at, target, action, None);
            return;
        }
        if found.is_empty()
            && let Some((at, button)) = self.find_spin_step_button(name, action)
        {
            self.dispatch_action(at, button, Action::Click, None);
            return;
        }
        let (at, target, _) = self.only(caller, name, None, Some(action));
        self.dispatch_action(at, target, action, None);
    }

    fn find_spin_step_button(&self, name: &str, action: Action) -> Option<(usize, AccessId)> {
        let step_label = match action {
            Action::Increment => crate::i18n::tr!("increase"),
            Action::Decrement => crate::i18n::tr!("decrease"),
            _ => return None,
        };
        let groups = self.matching(name, Some(Role::Group), None);
        if groups.len() != 1 {
            return None;
        }
        let (at, group_id, _) = &groups[0];
        let laid = &self.surfaces[*at];
        let focus = access::focus_of(laid.focus.focused(), std::iter::empty());
        let update = access::tree(&laid.root, (Role::Window, ""), focus, &[]);
        let mut stack = vec![*group_id];
        let mut found = None;
        while let Some(id) = stack.pop() {
            let Some((_, described)) = update.nodes.iter().find(|(listed, _)| *listed == id) else {
                continue;
            };
            if described.role() == accesskit::Role::Button
                && described.supports_action(Action::Click)
                && described.label() == Some(step_label.as_str())
            {
                if found.is_some() {
                    return None;
                }
                found = Some((*at, id));
            }
            stack.extend(described.children().iter().copied());
        }
        found
    }

    fn only(
        &self,
        caller: &str,
        name: &str,
        role: Option<Role>,
        action: Option<Action>,
    ) -> (usize, AccessId, Described) {
        let mut found = self.matching(name, role, action);
        match found.len() {
            1 => found.remove(0),
            0 => {
                let candidates: Vec<String> = self
                    .described()
                    .filter(|(_, _, described)| {
                        described.label().is_some()
                            || described.value().is_some()
                            || described.numeric_value().is_some()
                    })
                    .map(|(_, _, described)| describe_candidate(&described))
                    .collect();
                let role_note = role.map_or(String::new(), |r| format!(" of role {r:?}"));
                let action_note = action.map_or(String::new(), |a| format!(" supporting {a:?}"));
                panic!(
                    "{caller}: no view called {name:?}{role_note}{action_note}; visible views: {candidates:?}"
                );
            }
            many => {
                let matches: Vec<String> = found
                    .iter()
                    .enumerate()
                    .map(|(idx, (_, _, described))| {
                        format!("[{idx}] {}", describe_candidate(described))
                    })
                    .collect();
                panic!(
                    "{caller}: {many} views called {name:?} (disambiguate with press_as, press_nth, or press_key): {matches:?}"
                );
            }
        }
    }

    fn nth(
        &self,
        caller: &str,
        name: &str,
        index: usize,
        action: Action,
    ) -> (usize, AccessId, Described) {
        let mut found = self.matching(name, None, Some(action));
        if index < found.len() {
            return found.swap_remove(index);
        }
        let matches: Vec<String> = found
            .iter()
            .enumerate()
            .map(|(idx, (_, _, described))| format!("[{idx}] {}", describe_candidate(described)))
            .collect();
        panic!(
            "{caller}: index {index} out of range for {name:?} ({} matching views: {matches:?})",
            found.len()
        );
    }

    fn by_key(&self, caller: &str, key: Key, action: Action) -> (usize, AccessId, Described) {
        let mut found: Vec<_> = self
            .described()
            .filter(|(_, _, described)| described.supports_action(action))
            .filter(|(at, id, _)| {
                access::view_of(&self.surfaces[*at].root, *id).is_some_and(|target| {
                    subtree_has_key(&self.surfaces[*at].root, key, false, target)
                })
            })
            .collect();
        match found.len() {
            1 => found.remove(0),
            0 => panic!("{caller}: no view supporting {action:?} matches key {key:?}"),
            many => {
                let matches: Vec<String> = found
                    .iter()
                    .enumerate()
                    .map(|(idx, (_, _, described))| {
                        format!("[{idx}] {}", describe_candidate(described))
                    })
                    .collect();
                panic!(
                    "{caller}: {many} views supporting {action:?} match key {key:?}: {matches:?}"
                );
            }
        }
    }

    fn act(
        &mut self,
        caller: &str,
        name: &str,
        role: Option<Role>,
        action: Action,
        data: Option<ActionData>,
    ) {
        let (at, target, _) = self.only(caller, name, role, Some(action));
        self.dispatch_action(at, target, action, data);
    }

    fn dispatch_action(
        &mut self,
        at: usize,
        target: AccessId,
        action: Action,
        data: Option<ActionData>,
    ) {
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
                laid.root.close_popover_at(anchor, &mut told);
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
                laid.root.close_popover_at(anchor, &mut told);
                self.described = false;
            }
            Some(Asked::Focus(id)) => {
                laid.focus.focus_on(id);
                laid.focus.tell(&mut laid.root, &mut told);
                laid.focus.mark(&mut laid.root);
            }
            None => {}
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
                let mut focus = Focus::default();
                focus.keyboard(true);
                Laid {
                    key,
                    size: size.unwrap_or(self.default_size),
                    title,
                    root,
                    ids: Ids::default(),
                    focus,
                    popover_focus: None,
                }
            };
            let (width, height) = laid.size;
            laid.focus.allocate(
                &mut laid.root,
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
            laid.focus.tell(&mut laid.root, &mut told);
            laid.focus.mark(&mut laid.root);
            sync_popover_focus(&mut laid, &mut told);
            laid.root.tell_laid_out(&mut told);
            self.inbox.borrow_mut().extend(told);
            laid_out.push(laid);
        }
        self.surfaces = laid_out;
        let listed = self.component.subscriptions(&cx);
        self.subscribed.follow(listed, &self.sender);
        self.drain_commands();
    }

    fn drain_commands(&mut self) -> bool {
        let commands = std::mem::take(&mut *self.sender.asks().commands.borrow_mut());
        if commands.is_empty() {
            return false;
        }
        for command in commands {
            match command {
                Command::Focus(key, typing) => {
                    let mut focus_told = Vec::new();
                    for laid in &mut self.surfaces {
                        if laid.root.ask_focus_keyed(key, typing) {
                            laid.focus.tell(&mut laid.root, &mut focus_told);
                            laid.focus.mark(&mut laid.root);
                        }
                    }
                    self.inbox.borrow_mut().extend(focus_told);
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
        true
    }
}

fn describe_candidate(described: &Described) -> String {
    let mut out = format!("{:?}", described.role());
    if let Some(label) = described.label() {
        let _ = write!(out, " {label:?}");
    }
    if let Some(value) = described.value() {
        let _ = write!(out, " value={value:?}");
    } else if let Some(num) = described.numeric_value() {
        let _ = write!(out, " value={num}");
    }
    if described.is_disabled() {
        out.push_str(" (disabled)");
    }
    out
}

fn subtree_has_key<M>(node: &Node<M>, key: Key, in_keyed: bool, target: &Node<M>) -> bool {
    let matched = in_keyed || node.key == Some(key);
    if std::ptr::eq(node, target) {
        return matched;
    }
    for child in &node.children {
        if node.shown.shows(child) && subtree_has_key(child, key, matched, target) {
            return true;
        }
    }
    node.popover
        .as_ref()
        .is_some_and(|popover| subtree_has_key(&popover.root, key, matched, target))
}

fn parse_shortcut(accelerator: &str) -> Keystroke {
    let parsed = meridian_desktop::accelerator::parse(accelerator)
        .unwrap_or_else(|| panic!("shortcut: invalid accelerator {accelerator:?}"));
    let raw = xkb::keysym_from_name(parsed.key, xkb::KEYSYM_CASE_INSENSITIVE);
    assert!(
        raw != Keysym::NoSymbol,
        "shortcut: unknown key {:?} in accelerator {accelerator:?}",
        parsed.key
    );
    let plain = match raw.key_char() {
        Some(ch) if ch.is_ascii_uppercase() => {
            xkb::utf32_to_keysym(u32::from(ch.to_ascii_lowercase()))
        }
        _ => raw,
    };
    let keysym = if parsed.shift {
        match plain.key_char() {
            Some(ch) if ch.is_ascii_lowercase() => {
                xkb::utf32_to_keysym(u32::from(ch.to_ascii_uppercase()))
            }
            _ => raw,
        }
    } else {
        raw
    };
    let modifiers = Modifiers {
        shift: parsed.shift,
        control: parsed.control,
        alt: parsed.alt,
        logo: parsed.super_key,
        ..Modifiers::default()
    };
    let text = if modifiers.control || modifiers.alt || modifiers.logo {
        String::new()
    } else {
        match keysym.key_char() {
            Some(ch) if !ch.is_control() => ch.to_string(),
            _ => String::new(),
        }
    };
    let latin_keysym = crate::accelerator::is_latin(plain).then_some(plain);
    Keystroke {
        keysym,
        plain,
        text,
        modifiers,
        pressed: true,
        repeat: false,
        keycode: 0,
        latin_keysym,
    }
}

fn scroll_node<M>(node: &mut Node<M>, by: f32, told: &mut Vec<M>) -> bool {
    let Shown::Scroll(scrolled) = &mut node.shown else {
        return false;
    };
    scrolled.cancel_glide();
    scrolled.overscroll = 0.0;
    scrolled.offset = (scrolled.offset + by).clamp(0.0, scrolled.most);
    if let Some(on_scrolled) = node.handlers.get().and_then(|h| h.scrolled.as_ref()) {
        told.push(on_scrolled(scrolled.offset));
    }
    if let Some(on_bounds) = node.handlers.get().and_then(|h| h.scrolled_bounds.as_ref()) {
        told.push(on_bounds(ScrollBounds {
            offset: scrolled.offset,
            viewport: scrolled.shown,
            content: scrolled.most + scrolled.shown,
            max_offset: scrolled.most,
            at_end: scrolled.offset >= scrolled.most - 0.5,
        }));
    }
    true
}

fn apply_first_scroll<M>(node: &mut Node<M>, by: f32, told: &mut Vec<M>) -> bool {
    if scroll_node(node, by, told) {
        return true;
    }
    for child in &mut node.children {
        if node.shown.shows(child) && apply_first_scroll(child, by, told) {
            return true;
        }
    }
    node.popover
        .as_mut()
        .is_some_and(|popover| apply_first_scroll(&mut popover.root, by, told))
}

enum TargetScroll {
    NotFound,
    NeedAncestor,
    Done,
}

fn apply_scroll_for_target<M>(
    node: &mut Node<M>,
    target: *const Node<M>,
    by: f32,
    told: &mut Vec<M>,
) -> bool {
    matches!(
        scroll_for_target(node, target, by, told),
        TargetScroll::Done
    )
}

fn scroll_for_target<M>(
    node: &mut Node<M>,
    target: *const Node<M>,
    by: f32,
    told: &mut Vec<M>,
) -> TargetScroll {
    if std::ptr::eq(node, target) {
        return if apply_first_scroll(node, by, told) {
            TargetScroll::Done
        } else {
            TargetScroll::NeedAncestor
        };
    }
    let mut state = TargetScroll::NotFound;
    for child in &mut node.children {
        if !node.shown.shows(child) {
            continue;
        }
        state = scroll_for_target(child, target, by, told);
        if !matches!(state, TargetScroll::NotFound) {
            break;
        }
    }
    if matches!(state, TargetScroll::NotFound)
        && let Some(popover) = &mut node.popover
    {
        state = scroll_for_target(&mut popover.root, target, by, told);
    }
    if matches!(state, TargetScroll::NeedAncestor) && scroll_node(node, by, told) {
        return TargetScroll::Done;
    }
    state
}

fn popover_focus_mut(
    slot: &mut Option<(meridian_canvas::NodeId, Focus)>,
    anchor_id: meridian_canvas::NodeId,
) -> &mut Focus {
    if slot.as_ref().is_none_or(|(id, _)| *id != anchor_id) {
        let mut focus = Focus::default();
        focus.keyboard(true);
        *slot = Some((anchor_id, focus));
    }
    &mut slot.as_mut().expect("popover focus").1
}

fn popover_shortcut<M: Clone>(
    laid: &mut Laid<M>,
    keystroke: &Keystroke,
    typesetter: &mut Typesetter,
    told: &mut Vec<M>,
) -> Option<(Option<Clip>, bool)> {
    let anchor_id = topmost_popover_id(&laid.root)?;
    let telling = told.len();
    let (clip, owned, dismissed) = {
        let anchor = crate::app::anchor_of(&mut laid.root, anchor_id)?;
        let focus = popover_focus_mut(&mut laid.popover_focus, anchor_id);
        let clip = {
            let popover = anchor.popover.as_mut()?;
            focus.key(&mut popover.root, keystroke, typesetter, told)
        };
        let owned = anchor
            .popover
            .as_ref()
            .is_some_and(|popover| popover.options.owned);
        let dismissed = anchor
            .popover
            .as_ref()
            .and_then(|popover| popover.options.dismissed.clone());
        (clip, owned, dismissed)
    };
    let picked = laid
        .popover_focus
        .as_mut()
        .is_some_and(|(_, focus)| std::mem::take(&mut focus.pressed.picked));
    let escaped = keystroke.pressed && keystroke.keysym == Keysym::Escape && told.len() == telling;
    let mut closed = false;
    if picked || escaped {
        if owned {
            laid.root.close_popover_at(anchor_id, told);
        } else if let Some(dismissed) = dismissed {
            told.push(dismissed);
        }
        laid.popover_focus = None;
        closed = true;
    }
    Some((clip, closed))
}

fn topmost_popover_id<M>(node: &Node<M>) -> Option<meridian_canvas::NodeId> {
    if let Some(found) = node.children.iter().rev().find_map(topmost_popover_id) {
        return Some(found);
    }
    if let Some(popover) = &node.popover {
        return topmost_popover_id(&popover.root).or_else(|| crate::input::id_of(node));
    }
    None
}

fn sync_popover_focus<M>(laid: &mut Laid<M>, told: &mut Vec<M>) {
    let Some(anchor_id) = topmost_popover_id(&laid.root) else {
        laid.popover_focus = None;
        return;
    };
    let Some(anchor) = crate::app::anchor_of(&mut laid.root, anchor_id) else {
        laid.popover_focus = None;
        return;
    };
    let focus = popover_focus_mut(&mut laid.popover_focus, anchor_id);
    if let Some(popover) = &mut anchor.popover {
        focus.tell(&mut popover.root, told);
        focus.mark(&mut popover.root);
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
        Self::with_size(ROOM.0, ROOM.1, build)
    }

    /// Runs the app `build` makes in a main window sized `width` by `height`
    /// logical pixels.
    pub fn with_size(width: f32, height: f32, build: impl FnOnce(Sender<A::Message>) -> A) -> Self {
        let width = width.max(1.0);
        let height = height.max(1.0);
        let made = Made {
            options: WindowOptions::default().size(width.round() as u32, height.round() as u32),
            about: About::default(),
            shortcuts: Vec::new(),
            keeps_running: false,
        };
        Self(Driver::with_size(width, height, |sender| {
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
            .send_window_message(AppWindowMessage::State(state));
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

    use super::{AppDriver, Driver};
    use crate::{
        App, Body, Context, Page, Steps, View, Widget, WidgetAccess, WidgetInput, WidgetLayout,
        button, empty, entry, label,
        sender::Sender,
        slider, spin_row,
        surface::{Component, Surface, WindowOptions, window},
        view::{Axis, lazy_list, scroll},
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
                WindowOptions::default().size(120, 40),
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

    #[derive(Clone, Debug, PartialEq)]
    enum RichMsg {
        Delete(usize),
        Volume(f32),
        Copies(f64),
        Saved,
        FirstText(String),
        SecondText(String),
        Scrolled(f32),
    }

    struct RichApp {
        deleted: Vec<usize>,
        volume: f32,
        copies: f64,
        saves: usize,
        first_text: String,
        second_text: String,
        last_scroll: f32,
    }

    impl Default for RichApp {
        fn default() -> Self {
            Self {
                deleted: Vec::new(),
                volume: 0.5,
                copies: 2.0,
                saves: 0,
                first_text: String::new(),
                second_text: String::new(),
                last_scroll: 0.0,
            }
        }
    }

    impl App for RichApp {
        type Message = RichMsg;

        fn update(&mut self, message: RichMsg) {
            match message {
                RichMsg::Delete(idx) => self.deleted.push(idx),
                RichMsg::Volume(v) => self.volume = v,
                RichMsg::Copies(v) => self.copies = v,
                RichMsg::Saved => self.saves += 1,
                RichMsg::FirstText(text) => self.first_text = text,
                RichMsg::SecondText(text) => self.second_text = text,
                RichMsg::Scrolled(at) => self.last_scroll = at,
            }
        }

        fn body(&self, _: &Context) -> Body<RichMsg> {
            let content = crate::col![
                button("Delete").on_press(RichMsg::Delete(0)).key("del-0"),
                button("Delete").on_press(RichMsg::Delete(1)).key("del-1"),
                slider(self.volume, |value, _| RichMsg::Volume(value)).accessible_name("Volume"),
                spin_row(
                    "Copies",
                    self.copies,
                    Steps::new(1.0, 10.0, 1.0),
                    RichMsg::Copies,
                ),
                entry(&self.first_text)
                    .placeholder("Note")
                    .on_input(RichMsg::FirstText)
                    .autofocus()
                    .key("note-0"),
                entry(&self.second_text)
                    .placeholder("Note")
                    .on_input(RichMsg::SecondText)
                    .key("note-1"),
                scroll(
                    Axis::Down,
                    lazy_list(60, 40.0, |at| {
                        label(format!("Row {at}")).min_height(40.0).key(at)
                    }),
                )
                .min_height(120.0)
                .on_scrolled(RichMsg::Scrolled),
            ]
            .shortcut("<Control>s", RichMsg::Saved);
            Body::page(Page::new(content).title("Rich"))
        }
    }

    #[test]
    fn driver_supports_with_size_disambiguation_numeric_focus_shortcut_and_scroll() {
        let mut driver = AppDriver::with_size(640.0, 480.0, |_| RichApp::default());
        assert_eq!(driver.focused().as_deref(), Some("Note"));

        driver.press_nth("Delete", 1);
        driver.press_key("del-0");
        assert_eq!(driver.with(|app| app.deleted.clone()), vec![1, 0]);

        driver.type_into_nth("Note", 1, "second");
        driver.type_into_key("note-0", "first");
        assert_eq!(driver.with(|app| app.first_text.clone()), "first");
        assert_eq!(driver.with(|app| app.second_text.clone()), "second");

        driver.set_value("Volume", 75.0);
        assert_eq!(driver.numeric_value_of("Volume"), Some(75.0));
        driver.increment("Volume");
        assert!((driver.with(|app| app.volume) - 0.80).abs() < 1e-4);
        driver.decrement("Copies");
        assert!((driver.with(|app| app.copies) - 1.0).abs() < 1e-4);

        driver.focus("Volume");
        assert_eq!(driver.focused().as_deref(), Some("Volume"));

        driver.shortcut("<Control>s");
        assert_eq!(driver.with(|app| app.saves), 1);

        driver.scroll(200.0);
        assert!(driver.with(|app| app.last_scroll) >= 199.0);
        driver.scroll_in("Row 5", 100.0);
        assert!(driver.with(|app| app.last_scroll) >= 299.0);
    }

    #[test]
    fn only_and_drop_diagnostics_name_caller_and_candidates() {
        let mut driver = AppDriver::new(|_| RichApp::default());

        let missing = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            driver.type_into("MissingField", "abc");
        }))
        .expect_err("missing field must panic");
        let missing_msg = missing.downcast_ref::<String>().map_or("", String::as_str);
        assert!(missing_msg.contains("type_into:"), "got: {missing_msg}");
        assert!(missing_msg.contains("visible views:"), "got: {missing_msg}");

        let dup = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            driver.press("Delete");
        }))
        .expect_err("duplicate button must panic");
        let dup_msg = dup.downcast_ref::<String>().map_or("", String::as_str);
        assert!(dup_msg.contains("press: 2 views"), "got: {dup_msg}");
        assert!(dup_msg.contains("press_nth"), "got: {dup_msg}");

        let unhandled_drop = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            driver.drop_files("Volume", &["file:///tmp/x"]);
        }))
        .expect_err("unhandled drop must panic");
        let drop_msg = unhandled_drop
            .downcast_ref::<String>()
            .map_or("", String::as_str);
        assert!(
            drop_msg.contains("drop_files:") && drop_msg.contains("no drop handler"),
            "got: {drop_msg}"
        );
    }

    #[test]
    fn settle_drains_commands_when_update_changed_returns_false() {
        #[derive(Clone)]
        enum Msg {
            FocusSecond,
            CopyText,
            OpenUri,
        }

        struct SilentCommands {
            sender: Sender<Msg>,
        }

        impl App for SilentCommands {
            type Message = Msg;

            fn update(&mut self, _: Msg) {}

            fn update_changed(&mut self, message: Msg) -> bool {
                match message {
                    Msg::FocusSecond => self.sender.focus("second"),
                    Msg::CopyText => self.sender.copy_text("copied"),
                    Msg::OpenUri => self.sender.open("https://example.invalid"),
                }
                false
            }

            fn body(&self, _: &Context) -> Body<Msg> {
                Body::page(Page::new(crate::col![
                    button("First").on_press(Msg::FocusSecond).key("first"),
                    button("Second").on_press(Msg::CopyText).key("second"),
                    button("Open").on_press(Msg::OpenUri).key("open"),
                ]))
            }
        }

        let mut driver = AppDriver::new(|sender| SilentCommands { sender });
        driver.press("First");
        assert_eq!(
            driver.focused().as_deref(),
            Some("Second"),
            "focus command must be drained even when update_changed returns false"
        );
        driver.press("Second");
        assert_eq!(
            driver.clipboard_text(),
            Some("copied"),
            "copy_text command must be drained even when update_changed returns false"
        );
        driver.press("Open");
        assert_eq!(
            driver.opened(),
            ["https://example.invalid"],
            "open command must be drained even when update_changed returns false"
        );
    }
}
