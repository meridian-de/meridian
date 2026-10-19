//! A component shown: its views kept on its surfaces, drawn again after
//! what changes them, and what is pressed on them told to it.

use std::{
    cell::{Cell, RefCell},
    hash::Hash,
    rc::{Rc, Weak},
};

use meridian_canvas::{Edit, NodeId};
use meridian_text::Typesetter;

use crate::{
    display::Display,
    draw::{Drawing, Ids},
    seat::{Finger, Input},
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

/// A component running on the thread-default glib main context, for as
/// long as this is kept.
pub struct App<C: Component>(Rc<Running<C>>);

struct Running<C: Component> {
    display: Display,
    scheduled: Cell<bool>,
    state: RefCell<State<C>>,
}

struct State<C: Component> {
    component: C,
    messages: Vec<C::Message>,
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
    pointer: Option<(f32, f32)>,
    presses: Vec<(Finger, NodeId, (f32, f32))>,
}

impl<C: Component + 'static> App<C> {
    /// Shows `component` once the thread-default main context runs.
    pub fn new(display: &Display, component: C) -> Self {
        let running = Rc::new(Running {
            display: display.clone(),
            scheduled: Cell::new(false),
            state: RefCell::new(State {
                component,
                messages: Vec::new(),
                described: false,
                shown: Vec::new(),
                typesetter: Typesetter::default(),
            }),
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

    /// Tells the component `message`, then draws what it changed.
    pub fn send(&self, message: C::Message) {
        self.0.state.borrow_mut().messages.push(message);
        schedule(&self.0);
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

impl<C: Component> Running<C> {
    fn render(&self) {
        let state = &mut *self.state.borrow_mut();
        for shown in &mut state.shown {
            for cookie in shown.surface.take_settled() {
                shown.root.settle(cookie, &mut shown.gone);
            }
            for input in shown.surface.take_input() {
                state.messages.extend(shown.take(input));
            }
        }
        if !state.messages.is_empty() {
            for message in std::mem::take(&mut state.messages) {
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
                pointer: None,
                presses: Vec::new(),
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

impl<M: Clone> Shown<M> {
    fn take(&mut self, input: Input) -> Option<M> {
        match input {
            Input::Moved { by, x, y } => {
                if by == Finger::Pointer {
                    self.pointer = Some((x, y));
                }
                for press in self.presses.iter_mut().filter(|press| press.0 == by) {
                    press.2 = (x, y);
                }
            }
            Input::Left => self.pointer = None,
            Input::Down { by, x, y } => {
                if by == Finger::Pointer {
                    self.pointer = Some((x, y));
                }
                if let Some(pressed) = pressable(&self.root, x, y) {
                    self.presses.retain(|press| press.0 != by);
                    self.presses.push((by, pressed, (x, y)));
                }
            }
            Input::Up { by } => {
                let at = self.presses.iter().position(|press| press.0 == by)?;
                let (_, pressed, (x, y)) = self.presses.remove(at);
                return over(&self.root, pressed, x, y);
            }
            Input::Cancelled => self.presses.retain(|press| press.0 == Finger::Pointer),
        }
        None
    }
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
        touch(&mut self.root, (0.0, 0.0), self.pointer, &self.presses);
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

fn pressable<M>(node: &Node<M>, x: f32, y: f32) -> Option<NodeId> {
    if !node.place.contains(x, y) {
        return None;
    }
    let (x, y) = (x - node.place.x, y - node.place.y);
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .rev()
        .find_map(|child| pressable(child, x, y))
        .or_else(|| {
            node.on_press
                .as_ref()
                .and(node.sent.group.as_ref().map(|(id, _)| *id))
        })
}

fn over<M: Clone>(node: &Node<M>, pressed: NodeId, x: f32, y: f32) -> Option<M> {
    let (inside, x, y) = (
        node.place.contains(x, y),
        x - node.place.x,
        y - node.place.y,
    );
    if node
        .sent
        .group
        .as_ref()
        .is_some_and(|(id, _)| *id == pressed)
    {
        return node.on_press.clone().filter(|_| inside);
    }
    node.children
        .iter()
        .find_map(|child| over(child, pressed, x, y))
}

fn touch<M>(
    node: &mut Node<M>,
    origin: (f32, f32),
    pointer: Option<(f32, f32)>,
    presses: &[(Finger, NodeId, (f32, f32))],
) {
    let inside = |(x, y): (f32, f32)| node.place.contains(x - origin.0, y - origin.1);
    node.touched.hovered = pointer.is_some_and(inside);
    node.touched.pressed = node.sent.group.as_ref().is_some_and(|(id, _)| {
        presses
            .iter()
            .any(|&(_, pressed, at)| pressed == *id && inside(at))
    });
    let origin = (origin.0 + node.place.x, origin.1 + node.place.y);
    for child in &mut node.children {
        touch(child, origin, pointer, presses);
    }
}
