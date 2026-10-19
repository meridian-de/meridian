//! A component shown: its views kept on its surfaces, drawn again after
//! what changes them, and what is pressed on them told to it.

use std::{
    cell::{Cell, RefCell},
    hash::Hash,
    rc::{Rc, Weak},
    time::Instant,
};

use meridian_canvas::{Edit, NodeId};
use meridian_text::Typesetter;

use crate::{
    display::Display,
    draw::{Drawing, Ids},
    input::Fingers,
    surface::{Anchor, LayerOptions, LayerSurface},
    tree::{Node, Place},
    view::{Axis, Key, View},
};

/// What a part of the desktop shows, described anew from its state each
/// time a message changes it.
pub trait Component {
    /// What its views tell it, as they are used.
    type Message: Clone + 'static;

    fn update(&mut self, message: Self::Message);

    /// Its surfaces, each with what it shows.
    fn view(&self) -> Vec<Surface<Self::Message>>;
}

/// A layer surface showing `root`.
pub struct Surface<M> {
    key: Key,
    options: LayerOptions,
    root: View<M>,
}

/// A layer surface placed as `options` say, known among the component's
/// others by `key`. A size of 0 along an axis it is not stretched along
/// takes the room its view takes.
pub fn layer<M>(key: impl Hash, options: LayerOptions, root: View<M>) -> Surface<M> {
    Surface {
        key: Key::of(key),
        options,
        root,
    }
}

/// Tells a running component messages, from timers, buses and whatever
/// else it follows.
pub struct Sender<M> {
    inbox: Rc<RefCell<Vec<M>>>,
    wake: Weak<dyn Wake>,
}

impl<M> Clone for Sender<M> {
    fn clone(&self) -> Self {
        Self {
            inbox: Rc::clone(&self.inbox),
            wake: Weak::clone(&self.wake),
        }
    }
}

impl<M> Sender<M> {
    /// Tells the component `message`, then draws what it changed; nothing
    /// once it is no longer running.
    pub fn send(&self, message: M) {
        self.inbox.borrow_mut().push(message);
        if let Some(wake) = self.wake.upgrade() {
            wake.wake();
        }
    }
}

trait Wake {
    fn wake(self: Rc<Self>);
}

/// A component running on the thread-default glib main context, for as
/// long as this is kept.
pub struct App<C: Component>(Rc<Running<C>>);

struct Running<C: Component> {
    display: Display,
    scheduled: Cell<bool>,
    inbox: Rc<RefCell<Vec<C::Message>>>,
    sender: Sender<C::Message>,
    state: RefCell<State<C>>,
}

impl<C: Component + 'static> Wake for Running<C> {
    fn wake(self: Rc<Self>) {
        schedule(&self);
    }
}

struct State<C: Component> {
    component: C,
    described: bool,
    shown: Vec<Shown<C::Message>>,
    typesetter: Typesetter,
}

struct Shown<M> {
    key: Key,
    options: LayerOptions,
    sent: LayerOptions,
    surface: LayerSurface,
    root: Node<M>,
    gone: Vec<Node<M>>,
    ids: Ids,
    drawn: Option<(u32, u32)>,
    root_sent: Option<NodeId>,
    fingers: Fingers,
}

impl<C: Component + 'static> App<C> {
    /// Shows the component `build` makes, given what tells it messages,
    /// once the thread-default main context runs.
    pub fn new(display: &Display, build: impl FnOnce(Sender<C::Message>) -> C) -> Self {
        let running = Rc::new_cyclic(|weak: &Weak<Running<C>>| {
            let inbox = Rc::default();
            let wake: Weak<dyn Wake> = weak.clone();
            let sender = Sender {
                inbox: Rc::clone(&inbox),
                wake,
            };
            Running {
                display: display.clone(),
                scheduled: Cell::new(false),
                inbox,
                state: RefCell::new(State {
                    component: build(sender.clone()),
                    described: false,
                    shown: Vec::new(),
                    typesetter: Typesetter::default(),
                }),
                sender,
            }
        });
        let weak = Rc::downgrade(&running);
        display.on_change(move || {
            if let Some(running) = weak.upgrade() {
                schedule(&running);
            }
        });
        schedule(&running);
        Self(running)
    }

    /// What tells the component messages.
    pub fn sender(&self) -> Sender<C::Message> {
        self.0.sender.clone()
    }

    /// What `read` makes of the component as it is.
    pub fn with<R>(&self, read: impl FnOnce(&C) -> R) -> R {
        read(&self.0.state.borrow().component)
    }
}

fn schedule<C: Component + 'static>(running: &Rc<Running<C>>) {
    if running.scheduled.replace(true) {
        return;
    }
    let weak = glib::thread_guard::ThreadGuard::new(Rc::downgrade(running));
    let source = glib::idle_source_new(Some("render"), glib::Priority::HIGH_IDLE, move || {
        if let Some(running) = Weak::upgrade(weak.get_ref()) {
            running.scheduled.set(false);
            running.render();
        }
        glib::ControlFlow::Break
    });
    source.attach(Some(&glib::MainContext::ref_thread_default()));
}

impl<C: Component + 'static> Running<C> {
    fn render(self: &Rc<Self>) {
        let state = &mut *self.state.borrow_mut();
        let now = Instant::now();
        let mut messages = Vec::new();
        for shown in &mut state.shown {
            for cookie in shown.surface.take_settled() {
                shown.root.settle(cookie, &mut shown.gone);
            }
            for input in shown.surface.take_input() {
                let fingers = &mut shown.fingers;
                if let Some(long) = fingers.take(&shown.root, input, now, &mut messages) {
                    self.wake_at(long);
                }
            }
            shown.fingers.tick(&shown.root, now, &mut messages);
        }
        // Taken after what the fingers did, which comes first.
        messages.append(&mut self.inbox.borrow_mut());
        if !messages.is_empty() {
            for message in messages {
                state.component.update(message);
            }
            state.described = false;
        }
        if !state.described {
            state.described = true;
            let surfaces = state.component.view();
            describe(
                &self.display,
                &mut state.shown,
                surfaces,
                &mut state.typesetter,
            );
        }
        for shown in &mut state.shown {
            shown.draw(&self.display, &mut state.typesetter);
        }
    }

    fn wake_at(self: &Rc<Self>, then: Instant) {
        let weak = glib::thread_guard::ThreadGuard::new(Rc::downgrade(self));
        let wait = then.saturating_duration_since(Instant::now());
        let source =
            glib::timeout_source_new(wait, Some("wake"), glib::Priority::DEFAULT, move || {
                if let Some(running) = Weak::upgrade(weak.get_ref()) {
                    schedule(&running);
                }
                glib::ControlFlow::Break
            });
        source.attach(Some(&glib::MainContext::ref_thread_default()));
    }
}

fn describe<M>(
    display: &Display,
    shown: &mut Vec<Shown<M>>,
    surfaces: Vec<Surface<M>>,
    typesetter: &mut Typesetter,
) {
    let mut kept: Vec<Option<Shown<M>>> = std::mem::take(shown).into_iter().map(Some).collect();
    for described in surfaces {
        let found = kept.iter_mut().find(|kept| {
            kept.as_ref().is_some_and(|kept| {
                kept.key == described.key
                    && kept.options.layer == described.options.layer
                    && kept.options.namespace == described.options.namespace
            })
        });
        let surface = if let Some(mut kept) = found.and_then(Option::take) {
            kept.root.update(described.root, &mut kept.gone);
            kept.options = described.options;
            kept
        } else {
            let mut root = Node::new(described.root);
            let sent = sized(&described.options, &mut root, typesetter);
            Shown {
                key: described.key,
                surface: LayerSurface::new(display, &sent),
                options: described.options,
                sent,
                root,
                gone: Vec::new(),
                ids: Ids::default(),
                drawn: None,
                root_sent: None,
                fingers: Fingers::default(),
            }
        };
        shown.push(surface);
    }
}

fn sized<M>(
    options: &LayerOptions,
    root: &mut Node<M>,
    typesetter: &mut Typesetter,
) -> LayerOptions {
    let stretched = |edges: Anchor| options.anchor.contains(edges);
    let mut sized = options.clone();
    if sized.size.0 == 0 && !stretched(Anchor::Left | Anchor::Right) {
        sized.size.0 = whole(root.measure(Axis::Across, None, typesetter).1);
    }
    if sized.size.1 == 0 && !stretched(Anchor::Top | Anchor::Bottom) {
        let width = (sized.size.0 > 0).then_some(sized.size.0 as f32);
        sized.size.1 = whole(root.measure(Axis::Down, width, typesetter).1);
    }
    sized
}

fn whole(size: f32) -> u32 {
    // Never 0, which asks to be stretched between edges it is not
    // anchored to.
    (size.ceil() as u32).max(1)
}

impl<M> Shown<M> {
    fn draw(&mut self, display: &Display, typesetter: &mut Typesetter) {
        if self.surface.closed() {
            return;
        }
        let sent = sized(&self.options, &mut self.root, typesetter);
        if sent != self.sent {
            self.surface.reconfigure(&self.sent, &sent);
            self.sent = sent;
        }
        let Some(configured) = self.surface.size() else {
            return;
        };
        let size = (
            if self.sent.size.0 == 0 {
                configured.0
            } else {
                self.sent.size.0
            },
            if self.sent.size.1 == 0 {
                configured.1
            } else {
                self.sent.size.1
            },
        );
        self.root.allocate(
            Place {
                x: 0.0,
                y: 0.0,
                width: size.0 as f32,
                height: size.1 as f32,
            },
            typesetter,
        );
        self.fingers.mark(&mut self.root);
        let mut edits = Vec::new();
        if self.drawn != Some(size) {
            edits.push(Edit::Size {
                width: size.0,
                height: size.1,
            });
            self.drawn = Some(size);
        }
        let mut fonts = display.shared().fonts.borrow_mut();
        let mut drawing = Drawing {
            typesetter,
            fonts: &mut *fonts,
            ids: &mut self.ids,
            edits: &mut edits,
        };
        for gone in self.gone.drain(..) {
            drawing.forget(gone);
        }
        let root = drawing.node(&mut self.root, None).0;
        if self.root_sent != Some(root) {
            edits.push(Edit::Root(Some(root)));
            self.root_sent = Some(root);
        }
        if !edits.is_empty() || self.surface.configuring() {
            self.surface.edit(&edits);
        }
    }
}
