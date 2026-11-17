//! A component shown: its views kept on its surfaces, drawn again after
//! what changes them, and what is pressed on them told to it.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    hash::Hash,
    os::fd::{AsRawFd, OwnedFd},
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use meridian_canvas::{Edit, NodeId};
use meridian_motion::Spring;
use meridian_style::{Choices, Session, Style};
use meridian_text::Typesetter;
use rustix::time::TimerfdTimerFlags;

use wayland_client::protocol::wl_surface::WlSurface;

use crate::{
    IntoView,
    access::{self, Asked, Request},
    carry::Lifted,
    controls,
    display::Display,
    draw::{Drawing, Fade, Ids},
    focus::{self, Clip, Focus},
    haptics::Haptic,
    image::Pixels,
    input::{self, Fingers, Frame, Lift, WindowAsk},
    lock::SessionLock,
    picture,
    seat::Input,
    surface::{
        Anchor, Bounds, CopyError, CopySurface, IconSurface, KeyboardInteractivity, LayerOptions,
        LayerSurface, LockSurface, Parent, Placement, PopupSurface, Room, Showing, Tint,
        WindowOptions, WindowState, WindowSurface,
    },
    text_input::TextInput,
    tree::{Node, Place, Popover, Rest},
    view::{
        Axis, DragPreview, Finger, Key, Keysym, MakesIcon, Modifiers, Placed, Side, View,
        WindowControl,
    },
};

/// What a part of the desktop shows, described anew from its state each
/// time a message changes it.
pub trait Component {
    /// What its views tell it, as they are used.
    type Message: Clone + 'static;

    fn update(&mut self, message: Self::Message);

    /// Its surfaces, each with what it shows. Their views are painted in
    /// the style's paints and parts, which follow the style without being
    /// described again; `cx` tells the style for what else depends on it.
    fn view(&self, cx: &Context) -> Vec<Surface<Self::Message>>;

    /// The choices its style is made of, from the `session`'s: those, but
    /// for one that keeps a look of its own, as a screen always dark.
    fn choices(&self, session: Choices) -> Choices {
        session
    }
}

/// What a component's views are described in.
pub struct Context {
    style: Style,
}

impl Context {
    /// The style its surfaces are drawn in.
    pub fn style(&self) -> &Style {
        &self.style
    }
}

/// A surface showing `root`.
pub struct Surface<M> {
    key: Key,
    role: Role,
    root: View<M>,
    fading: Option<Fading>,
    shown: Option<M>,
    gone: Option<M>,
    output: Option<OnOutput<M>>,
    mobile: Option<OnMobile<M>>,
    covered: Option<OnCovered<M>>,
    behind: Option<OnBehind<M>>,
    tint: Option<(u32, OnTint<M>)>,
    measured_over: Option<u32>,
    made: Option<OnMade<M>>,
    copied: Option<OnCopied<M>>,
    close: Option<M>,
    state: Option<OnState<M>>,
    shortcuts: Option<OnTakenBack<M>>,
    hidden: bool,
}

type OnState<M> = Rc<dyn Fn(WindowState) -> M>;

type OnTakenBack<M> = Rc<dyn Fn(Modifiers) -> M>;

type OnCopied<M> = Rc<dyn Fn(Result<Pixels, CopyError>) -> M>;

type OnOutput<M> = Rc<dyn Fn(String) -> M>;
type OnMobile<M> = Rc<dyn Fn(bool) -> M>;
type OnCovered<M> = Rc<dyn Fn(bool) -> M>;
type OnBehind<M> = Rc<dyn Fn(f32) -> M>;
type OnTint<M> = Rc<dyn Fn(Option<meridian_style::Color>) -> M>;

type OnMade<M> = Box<dyn Fn(WlSurface) -> M>;

#[derive(Debug, Clone, Copy)]
struct Fading {
    spring: Spring,
    coming: bool,
    zoom: Option<f32>,
}

impl<M> Surface<M> {
    /// Fading in on `spring` as it first shows. A layer surface no longer
    /// described lets go of the keyboard, the pointer and fingers at once,
    /// and fades out on `spring` before it goes.
    #[must_use]
    pub fn fading(mut self, spring: Spring) -> Self {
        self.fading = Some(Fading {
            spring,
            coming: true,
            zoom: None,
        });
        self
    }

    /// Fading in on `spring` as it first shows, from `zoom` times its size,
    /// and out to it once no longer described, as [`Surface::fading`].
    #[must_use]
    pub fn zooming(mut self, spring: Spring, zoom: f32) -> Self {
        self.fading = Some(Fading {
            spring,
            coming: true,
            zoom: Some(zoom),
        });
        self
    }

    /// There at once as it first shows, and going as [`Surface::fading`]
    /// goes.
    #[must_use]
    pub fn fading_out(mut self, spring: Spring) -> Self {
        self.fading = Some(Fading {
            spring,
            coming: false,
            zoom: None,
        });
        self
    }

    /// Kept while `hidden`, showing nothing and taking no input, with its
    /// view drawn and what it shows asked for all the same: shown again,
    /// it is there complete at once. As it hides, a fading one fades out,
    /// and is told gone once out; it fades in again as it shows.
    #[must_use]
    pub fn hidden(mut self, hidden: bool) -> Self {
        self.hidden = hidden;
        self
    }

    /// Has the component told `message` once it is first drawn, for what
    /// is to change on it from how it first showed.
    #[must_use]
    pub fn on_shown(mut self, message: M) -> Self {
        self.shown = Some(message);
        self
    }

    /// Has the component told `message` once it is gone, no longer
    /// described: when it fades, after it faded out, by when the compositor
    /// has given the keyboard back to what had it.
    #[must_use]
    pub fn on_gone(mut self, message: M) -> Self {
        self.gone = Some(message);
        self
    }

    /// Has the component told what `made` makes of its Wayland surface,
    /// each time one is made for it: for what the compositor is told of
    /// a surface by protocols of its own.
    #[must_use]
    pub fn on_made(mut self, made: impl Fn(WlSurface) -> M + 'static) -> Self {
        self.made = Some(Box::new(made));
        self
    }

    /// Has the component told what `went` makes of the name of the
    /// output a layer surface shows on, each time it goes on another.
    #[must_use]
    pub fn on_output(mut self, went: impl Fn(String) -> M + 'static) -> Self {
        self.output = Some(Rc::new(went));
        self
    }

    /// Has the component told whether the output the surface went on is
    /// laid out as a phone's, once it is on one and each time that changes.
    #[must_use]
    pub fn on_mobile(mut self, went: impl Fn(bool) -> M + 'static) -> Self {
        self.mobile = Some(Rc::new(went));
        self
    }

    /// Has the component told `message` when a window is asked to close,
    /// by the compositor or as the window it is a dialog of goes: it
    /// closes once no longer described.
    #[must_use]
    pub fn on_close(mut self, message: M) -> Self {
        self.close = Some(message);
        self
    }

    /// Has a window take every key, the compositor's shortcuts too, and its
    /// component told what `taken_back` makes of the modifiers held as the
    /// compositor takes them back, which it does on a shortcut of its own
    /// until the window is focused again.
    #[must_use]
    pub fn keeps_shortcuts(mut self, taken_back: impl Fn(Modifiers) -> M + 'static) -> Self {
        self.shortcuts = Some(Rc::new(taken_back));
        self
    }

    /// Has the component told what `changed` makes of how a window is,
    /// each time that changes.
    #[must_use]
    pub fn on_window_state(mut self, changed: impl Fn(WindowState) -> M + 'static) -> Self {
        self.state = Some(Rc::new(changed));
        self
    }
}

enum Role {
    Layer(LayerOptions),
    Lock(SessionLock, String),
    Copy((u32, u32), u32),
    Window(WindowOptions),
}

/// A layer surface placed as `options` say, known among the component's
/// others by `key`. A size of 0 along an axis it is not stretched along
/// takes the room its view takes.
pub fn layer<M>(key: impl Hash, options: LayerOptions, root: impl IntoView<M>) -> Surface<M> {
    let root = root.into();
    Surface {
        key: Key::of(key),
        role: Role::Layer(options),
        root,
        fading: None,
        shown: None,
        gone: None,
        output: None,
        mobile: None,
        covered: None,
        behind: None,
        tint: None,
        measured_over: None,
        made: None,
        copied: None,
        close: None,
        state: None,
        shortcuts: None,
        hidden: false,
    }
}

/// A surface never shown, drawing `root` at `size` in logical pixels and
/// copied once at `scale` into what the component is told by `copied`:
/// pixels, or why there are none. It is copied once it is drawn with the
/// pictures it shows read, and once only for as long as it is described
/// at that size and scale.
pub fn copy<M>(
    key: impl Hash,
    size: (u32, u32),
    scale: f64,
    root: impl IntoView<M>,
    copied: impl Fn(Result<Pixels, CopyError>) -> M + 'static,
) -> Surface<M> {
    let root = root.into();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a scale is a small positive number"
    )]
    let scale = (scale * 120.0).round().max(1.0) as u32;
    Surface {
        key: Key::of(key),
        role: Role::Copy(size, scale),
        root,
        fading: None,
        shown: None,
        gone: None,
        output: None,
        mobile: None,
        covered: None,
        behind: None,
        tint: None,
        measured_over: None,
        made: None,
        copied: Some(Rc::new(copied)),
        close: None,
        state: None,
        shortcuts: None,
        hidden: false,
    }
}

impl<M: 'static> Surface<M> {
    fn in_style(&mut self, style: &Style) {
        self.root.in_style(style);
        if let Role::Window(_) = self.role {
            let look = &mut self.root.look;
            if look.fill.is_none() && look.glass.is_none() {
                look.fill = Some(style.dialog.background.into());
            }
            look.foreground
                .get_or_insert(style.dialog.foreground.into());
        }
    }
}

/// A window as `options` say, known among the component's others by
/// `key`. Meridian frames it, draws its shadow and rounds its corners; its
/// view draws the rest. Dragged where nothing in its view takes the press,
/// nor a text field is, it moves. It is filled in the window's color
/// unless its view has a fill or glass of its own.
pub fn window<M>(key: impl Hash, options: WindowOptions, root: impl IntoView<M>) -> Surface<M> {
    let mut root = root.into();
    root.handlers.backdrop = true;
    Surface {
        key: Key::of(key),
        role: Role::Window(options),
        root,
        fading: None,
        shown: None,
        gone: None,
        output: None,
        mobile: None,
        covered: None,
        behind: None,
        tint: None,
        measured_over: None,
        made: None,
        copied: None,
        close: None,
        state: None,
        shortcuts: None,
        hidden: false,
    }
}

/// The surface of `lock` on the output named `output`, covering it: shown
/// once the lock holds, and gone once it is let go of. Views on it show no
/// popovers, as nothing can be shown over a lock.
pub fn lock_surface<M>(
    lock: &SessionLock,
    output: impl Into<String>,
    root: impl IntoView<M>,
) -> Surface<M> {
    let root = root.into();
    let output = output.into();
    Surface {
        key: Key::of(&output),
        role: Role::Lock(lock.clone(), output),
        root,
        fading: None,
        shown: None,
        gone: None,
        output: None,
        mobile: None,
        covered: None,
        behind: None,
        tint: None,
        measured_over: None,
        made: None,
        copied: None,
        close: None,
        state: None,
        shortcuts: None,
        hidden: false,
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

impl<M: 'static> Sender<M> {
    /// Tells the component `message` after `delay`, unless the timer is
    /// dropped first.
    pub fn after(&self, delay: Duration, message: M) -> Timer {
        // Run only on this thread, by the context it is attached to.
        let told =
            glib::thread_guard::ThreadGuard::new(RefCell::new(Some((self.clone(), message))));
        Timer::attached(glib::timeout_source_new(
            delay,
            Some("timer"),
            glib::Priority::DEFAULT,
            move || {
                if let Some((sender, message)) = told.get_ref().take() {
                    sender.send(message);
                }
                glib::ControlFlow::Break
            },
        ))
    }

    /// Tells the component `message` each time the wall clock turns a
    /// whole minute, and whenever the clock is set, until the timer is
    /// dropped. It keeps to the wall clock across a suspend, which a timer
    /// of [`Self::every`] does not count.
    pub fn each_minute(&self, message: M) -> Timer
    where
        M: Clone,
    {
        let clock = rustix::time::timerfd_create(
            rustix::time::TimerfdClockId::Realtime,
            rustix::time::TimerfdFlags::CLOEXEC | rustix::time::TimerfdFlags::NONBLOCK,
        )
        .and_then(|clock| arm_for_next_minute(&clock).map(|()| clock));
        let clock = match clock {
            Ok(clock) => clock,
            Err(error) => {
                tracing::warn!("no clock to wait for the minute on: {error}");
                return self.every(Duration::from_secs(1), message);
            }
        };
        let told = glib::thread_guard::ThreadGuard::new((self.clone(), message));
        Timer::attached(glib_unix::fd_source_new(
            clock.as_raw_fd(),
            glib::IOCondition::IN,
            Some("clock"),
            glib::Priority::DEFAULT,
            move |_, _| {
                // Fails with ECANCELED when the clock was set instead.
                let _ = rustix::io::read(&clock, &mut [0; 8]);
                if let Err(error) = arm_for_next_minute(&clock) {
                    tracing::warn!("the clock stops: {error}");
                    return glib::ControlFlow::Break;
                }
                let (sender, message) = told.get_ref();
                sender.send(message.clone());
                glib::ControlFlow::Continue
            },
        ))
    }

    /// Tells the component `message` every `period`, until the timer is
    /// dropped.
    pub fn every(&self, period: Duration, message: M) -> Timer
    where
        M: Clone,
    {
        let told = glib::thread_guard::ThreadGuard::new((self.clone(), message));
        Timer::attached(glib::timeout_source_new(
            period,
            Some("timer"),
            glib::Priority::DEFAULT,
            move || {
                let (sender, message) = told.get_ref();
                sender.send(message.clone());
                glib::ControlFlow::Continue
            },
        ))
    }
}

impl<M: 'static> Sender<M> {
    /// Runs `work` on the thread's main context and tells the component
    /// what it comes to, unless the task is dropped first.
    pub fn spawn(&self, work: impl Future<Output = M> + 'static) -> Task {
        let sender = self.clone();
        Task(Some(glib::spawn_future_local(async move {
            sender.send(work.await);
        })))
    }

    /// Runs `work`, which blocks, on a thread of the pool and tells the
    /// component what it comes to, unless the task is dropped first: the
    /// thread still runs it to its end. A panic there goes on here.
    pub fn spawn_blocking(&self, work: impl FnOnce() -> M + Send + 'static) -> Task
    where
        M: Send,
    {
        let done = gio::spawn_blocking(work);
        self.spawn(async move {
            match done.await {
                Ok(message) => message,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        })
    }
}

/// Work telling its component what it comes to, stopped once dropped
/// unless let go of with [`Task::detach`].
#[must_use = "dropped, the task is stopped"]
pub struct Task(Option<glib::JoinHandle<()>>);

impl Task {
    /// Lets it run to its end, kept or not.
    pub fn detach(mut self) {
        self.0 = None;
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        if let Some(running) = self.0.take() {
            running.abort();
        }
    }
}

fn arm_for_next_minute(clock: &OwnedFd) -> rustix::io::Result<()> {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Realtime);
    let next = rustix::time::Timespec {
        tv_sec: (now.tv_sec.div_euclid(60) + 1) * 60,
        tv_nsec: 0,
    };
    let at = rustix::time::Itimerspec {
        it_interval: rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        },
        it_value: next,
    };
    rustix::time::timerfd_settime(
        clock,
        TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET,
        &at,
    )
    .map(drop)
}

/// A message to tell later, or again and again, for as long as this is
/// kept.
#[must_use = "dropped, the timer is stopped"]
pub struct Timer(glib::Source);

impl Timer {
    fn attached(source: glib::Source) -> Self {
        source.attach(Some(&glib::MainContext::ref_thread_default()));
        Self(source)
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.0.destroy();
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
    session: Session,
    style: Cell<Style>,
    /// Whether the session's choices changed since the style was made.
    restyled: Cell<bool>,
    scheduled: Cell<bool>,
    inbox: Rc<RefCell<Vec<C::Message>>>,
    sender: Sender<C::Message>,
    asked: async_channel::Sender<(Key, Request)>,
    presenting: RefCell<Option<Present>>,
    showing: Cell<bool>,
    on_showing: RefCell<Option<OnShowing>>,
    state: RefCell<State<C>>,
}

struct Present {
    token: Option<String>,
}

type OnShowing = Box<dyn Fn(bool)>;

impl<C: Component + 'static> Wake for Running<C> {
    fn wake(self: Rc<Self>) {
        schedule(&self);
    }
}

struct State<C: Component> {
    component: C,
    described: bool,
    shown: Vec<Shown<C::Message>>,
    carrying: Vec<Carrying<C::Message>>,
    told: Vec<C::Message>,
    typesetter: Typesetter,
    expiry_wake: Option<Instant>,
}

struct Carrying<M> {
    lifted: Lifted,
    ended: Option<M>,
    refused: Option<M>,
    turned_down: Rc<Cell<bool>>,
    icon: MakesIcon<M>,
    lifting: DragPreview,
    root: Node<M>,
    gone: Vec<Node<M>>,
    /// What it measured as it was taken up.
    size: (u32, u32),
    // Before the surface, as the popups of the others.
    drawn: Drawn,
    surface: IconSurface,
}

impl<M: 'static> Carrying<M> {
    /// Drags `lift` off `origin`, its icon held by its middle unless it
    /// says otherwise: what to tell at once when the drag cannot begin.
    fn lift(
        display: &Display,
        lift: Lift<M>,
        origin: &WlSurface,
        typesetter: &mut Typesetter,
    ) -> Result<Self, Option<M>> {
        let surface = IconSurface::new(display);
        let Some(lifted) =
            display.lift(lift.carried, lift.thrown_away, origin, surface.wl_surface())
        else {
            return Err(lift.ended);
        };
        let mut root = Node::new((lift.icon)(&lift.lifting));
        let width = whole(root.measure(Axis::Across, None, typesetter).1);
        let height = whole(root.measure(Axis::Down, Some(width as f32), typesetter).1);
        let half = |side: u32| (side / 2) as f32;
        let held = root
            .look
            .held
            .map_or((half(width), half(height)), |held| (held.x, held.y));
        let point = |at: f32| at.round() as i32;
        surface.hold_by((point(held.0), point(held.1)));
        Ok(Self {
            lifted,
            ended: lift.ended,
            refused: lift.refused,
            turned_down: lift.turned_down,
            icon: lift.icon,
            lifting: lift.lifting,
            root,
            gone: Vec::new(),
            size: (width, height),
            drawn: Drawn::default(),
            surface,
        })
    }

    fn follow(&mut self) {
        let taken = self.lifted.taken();
        if taken == self.lifting.taken {
            return;
        }
        self.lifting.taken = taken;
        self.root.update((self.icon)(&self.lifting), &mut self.gone);
    }

    fn draw(&mut self, display: &Display, typesetter: &mut Typesetter, style: &Style) {
        let (width, height) = self.size;
        let on = On {
            surface: &self.surface,
            parent: None,
            size: self.size,
            content: Place {
                x: 0.0,
                y: 0.0,
                width: width as f32,
                height: height as f32,
            },
            solid: None,
            shows: true,
        };
        self.drawn.draw(
            on,
            &mut self.root,
            &mut self.gone,
            None,
            display,
            typesetter,
            style,
        );
    }
}

struct Shown<M> {
    key: Key,
    root: Node<M>,
    gone: Vec<Node<M>>,
    fading: Option<Fading>,
    told_shown: Option<M>,
    drawn_once: bool,
    told_gone: Option<M>,
    told_output: Option<OnOutput<M>>,
    output: Option<String>,
    told_mobile: Option<OnMobile<M>>,
    mobile: Option<bool>,
    told_covered: Option<OnCovered<M>>,
    covered: bool,
    /// Told how light what is behind a layer is, what it was told last,
    /// and the size measured.
    told_behind: Option<OnBehind<M>>,
    behind: Option<u32>,
    told_tint: Option<(u32, OnTint<M>)>,
    tint: Option<Tint>,
    /// How far down from its top a layer is measured over, if not whole.
    told_measured: Option<u32>,
    tinting: Option<(u32, u32, u32)>,
    gauged: Option<(u32, u32)>,
    told_close: Option<M>,
    told_state: Option<OnState<M>>,
    state: Option<WindowState>,
    told_shortcuts: Option<OnTakenBack<M>>,
    access: Option<access::Window>,
    access_keyboard: Option<bool>,
    access_stale: bool,
    access_told: Option<(Option<accesskit::NodeId>, access::Origins)>,
    leaving: Option<u32>,
    fading_out: bool,
    left: bool,
    hidden: bool,
    // Before the surface, for the popups open from it.
    drawn: Drawn,
    surface: Shell<M>,
}

enum Shell<M> {
    Layer {
        options: LayerOptions,
        sent: LayerOptions,
        surface: LayerSurface,
    },
    Lock {
        lock: SessionLock,
        output: String,
        surface: LockSurface,
    },
    Copy {
        surface: CopySurface,
        copied: Option<OnCopied<M>>,
    },
    Window {
        options: WindowOptions,
        sent: WindowOptions,
        chosen: Option<(u32, u32)>,
        surface: Box<WindowSurface>,
    },
}

impl<M> Shell<M> {
    fn make(
        display: &Display,
        role: Role,
        copied: Option<OnCopied<M>>,
        root: &mut Node<M>,
        typesetter: &mut Typesetter,
        hidden: bool,
    ) -> Option<Self> {
        Some(match role {
            Role::Layer(mut options) => {
                if hidden {
                    options.keyboard = KeyboardInteractivity::None;
                }
                let sent = sized(&options, root, typesetter);
                let surface = LayerSurface::new(display, &sent);
                if hidden {
                    surface.let_go();
                }
                Shell::Layer {
                    surface,
                    options,
                    sent,
                }
            }
            Role::Lock(lock, output) => {
                let surface = LockSurface::new(display, &lock, &output)?;
                Shell::Lock {
                    lock,
                    output,
                    surface,
                }
            }
            Role::Copy(size, scale) => Shell::Copy {
                surface: CopySurface::new(display, size, scale),
                copied,
            },
            Role::Window(options) => Shell::Window {
                surface: Box::new(WindowSurface::new(
                    display,
                    &options,
                    least(&options, root, typesetter),
                )),
                sent: options.clone(),
                options,
                chosen: None,
            },
        })
    }

    fn named(&self) -> (access::Role, String) {
        match self {
            Self::Layer { options, .. } => (access::Role::Pane, options.namespace.clone()),
            Self::Window { options, .. } => (access::Role::Window, options.title.clone()),
            Self::Lock { .. } | Self::Copy { .. } => (access::Role::Window, String::new()),
        }
    }

    fn showing(&self) -> &dyn Showing {
        match self {
            Self::Layer { surface, .. } => surface,
            Self::Lock { surface, .. } => surface,
            Self::Copy { surface, .. } => surface,
            Self::Window { surface, .. } => &**surface,
        }
    }

    fn closed(&self) -> bool {
        match self {
            Self::Layer { surface, .. } => surface.closed(),
            Self::Lock { lock, surface, .. } => lock.object().is_none() || surface.closed(),
            Self::Copy { .. } | Self::Window { .. } => false,
        }
    }

    fn keeps(&self, role: &Role) -> bool {
        // A layer surface keeps its namespace and output, and its layer
        // where the compositor moves none between layers.
        let kept = match (self, role) {
            (
                Self::Layer {
                    options, surface, ..
                },
                Role::Layer(described),
            ) => {
                (options.layer == described.layer || surface.moves_between_layers())
                    && options.namespace == described.namespace
                    && options.output == described.output
            }
            (Self::Lock { lock, output, .. }, Role::Lock(described, on)) => {
                lock.same(described) && output == on
            }
            (Self::Copy { surface, .. }, Role::Copy(size, scale)) => {
                surface.sized() == (*size, *scale)
            }
            (Self::Window { options, .. }, Role::Window(described)) => {
                options.app_id == described.app_id
                    && options.parent == described.parent
                    && options.modal == described.modal
            }
            _ => false,
        };
        kept && !self.closed()
    }
}

#[derive(Default)]
struct Drawn {
    ids: Ids,
    size: Option<(u32, u32)>,
    root: Option<NodeId>,
    fingers: Fingers,
    focus: Focus,
    text_input: TextInput,
    pasting: Option<NodeId>,
    pictures: picture::Shown,
    popups: Vec<Popup>,
    closed_by_press: bool,
    hovered_open: Option<NodeId>,
    sent: bool,
    style: Option<Style>,
    keys: KeysHeld,
    picked: bool,
    escaped: bool,
}

/// Keys put back for a view the focus may go to that came since the
/// surface was drawn.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum KeysHeld {
    #[default]
    No,
    ForDrawing,
    Drawn,
}

struct Popup {
    anchor: NodeId,
    placement: Placement,
    shaped: Option<(Room, (u32, u32), bool)>,
    told: Option<Bounds>,
    dismissed: bool,
    grabs: bool,
    // Before the surface: the popups open from it, in here, are destroyed
    // first, as xdg-shell asks.
    drawn: Drawn,
    surface: PopupSurface,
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
            // An app drawing itself may be sandboxed, or under another
            // desktop: the portal tells it the session's look.
            let session = if display.draws_itself() {
                zbus::block_on(crate::bus::session())
                    .ok()
                    .and_then(|bus| Session::portal(&bus))
                    .unwrap_or_else(Session::open)
            } else {
                Session::open()
            };
            let component = build(sender.clone());
            let (asked, heard) = async_channel::unbounded();
            let weak = weak.clone();
            glib::spawn_future_local(async move {
                while let Ok((key, request)) = heard.recv().await {
                    let Some(running) = weak.upgrade() else {
                        break;
                    };
                    running.accessed(key, request);
                }
            });
            Running {
                display: display.clone(),
                style: Cell::new(Style::new(component.choices(session.choices()))),
                // The session's fonts are taken as it first draws.
                restyled: Cell::new(true),
                session,
                scheduled: Cell::new(false),
                inbox,
                asked,
                presenting: RefCell::default(),
                showing: Cell::new(false),
                on_showing: RefCell::default(),
                state: RefCell::new(State {
                    component,
                    described: false,
                    shown: Vec::new(),
                    carrying: Vec::new(),
                    told: Vec::new(),
                    typesetter: Typesetter::default(),
                    expiry_wake: None,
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
        let weak = Rc::downgrade(&running);
        // A component can change a choice as it is updated, which the
        // session tells of at once, so the style is made again as it draws.
        running.session.connect_changed(move || {
            if let Some(running) = weak.upgrade() {
                running.restyled.set(true);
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

    /// The Wayland surface of the layer shown as `key`, while it is: for
    /// what the compositor is told of a surface by protocols of its own.
    pub fn wl_surface(&self, key: impl Hash) -> Option<WlSurface> {
        let key = Key::of(key);
        self.0
            .state
            .borrow()
            .shown
            .iter()
            .find(|shown| shown.key == key && shown.leaving.is_none())
            .map(|shown| shown.surface.showing().wl_surface().clone())
    }

    /// Brings its first window forward once it is drawn, with `token`, the
    /// one the program was started with.
    pub fn present(&self, token: Option<String>) {
        self.0.presenting.replace(Some(Present { token }));
        schedule(&self.0);
    }

    pub(crate) fn on_showing(&self, changed: impl Fn(bool) + 'static) {
        self.0.on_showing.replace(Some(Box::new(changed)));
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
    fn restyle(&self, state: &mut State<C>) {
        let choices = state.component.choices(self.session.choices());
        let style = Style::new(choices);
        if self.style.replace(style) != style {
            state.described = false;
        }
        self.display.follow_rendering(
            &self.session.rendering(),
            style.glass(meridian_style::Tier::Card).fill,
            choices.accent,
            choices.glass_clarity,
        );
        let (interface, scale) = self.session.text();
        if state.typesetter.follow_session(&interface, scale) {
            for shown in &mut state.shown {
                shown.root.retypeset();
            }
            state.described = false;
        }
    }

    fn render(self: &Rc<Self>) {
        let state = &mut *self.state.borrow_mut();
        let now = Instant::now();
        let mut messages = std::mem::take(&mut state.told);
        let mut wakes = Vec::new();
        let mut clips = Vec::new();
        let mut lifts = Vec::new();
        let mut taking = None;
        let mut more = false;
        let mut felt = Vec::new();
        for shown in &mut state.shown {
            let mut heard = Heard {
                now,
                typesetter: &mut state.typesetter,
                told: &mut messages,
                wakes: &mut wakes,
                clips: &mut clips,
                lifts: &mut lifts,
                taking: &mut taking,
                more: &mut more,
                felt: &mut felt,
            };
            let settled = shown.drawn.take(
                shown.surface.showing(),
                (&mut shown.root, &mut shown.gone),
                None,
                &mut heard,
            );
            shown.left |= shown
                .leaving
                .is_some_and(|cookie| settled.contains(&cookie));
            shown.ask_window(&self.display);
            messages.extend(shown.window_told());
        }
        leave(&mut state.shown, &mut messages);
        if let Some(taken) = taking {
            self.display.take_carried(taken);
        }
        self.carry(state, lifts, more, &mut messages);
        for then in wakes {
            self.wake_at(then);
        }
        self.ask_display(clips, felt);
        // Taken after what the fingers did, which comes first.
        messages.append(&mut self.inbox.borrow_mut());
        if !messages.is_empty() {
            for message in messages {
                state.component.update(message);
            }
            state.described = false;
        }
        if self.restyled.take() {
            self.restyle(state);
        }
        let style = self.style.get();
        let mut told = Vec::new();
        if !state.described {
            state.described = true;
            let mut surfaces = state.component.view(&Context { style });
            for surface in &mut surfaces {
                surface.in_style(&style);
            }
            describe(
                &self.display,
                &self.asked,
                &mut state.shown,
                surfaces,
                &mut state.typesetter,
                &mut told,
            );
        }
        for carrying in state
            .carrying
            .iter_mut()
            .filter(|carrying| carrying.lifted.answered())
        {
            carrying.follow();
            carrying.draw(&self.display, &mut state.typesetter, &style);
        }
        let again = self.draw_due(state, &style, &mut told);
        // After drawing, which marks what the pointer is on, and with the
        // views as the component last described them.
        let due = (state.shown.iter_mut())
            .filter_map(|shown| shown.root.expire(now, &mut told))
            .min();
        if due != state.expiry_wake
            && let Some(due) = due
        {
            self.wake_at(due);
        }
        state.expiry_wake = due;
        self.display.redraw_due();
        let hid = leave(&mut state.shown, &mut told);
        self.drawn(&state.shown);
        let telling = !told.is_empty();
        state.told.append(&mut told);
        if again || more || hid || telling {
            schedule(self);
        }
    }

    /// Draws each surface the compositor showed what it last committed, the
    /// rest once it has, telling the component in `told` what came of it:
    /// whether input is to be taken again, the focus moved since it was
    /// marked or keys held for drawing.
    fn draw_due(&self, state: &mut State<C>, style: &Style, told: &mut Vec<C::Message>) -> bool {
        let mut again = false;
        for shown in &mut state.shown {
            let held = shown.drawn.keys_held();
            let draws = shown.draws_now();
            if draws {
                shown.draw(&self.display, &mut state.typesetter, style);
                again |= held && !shown.drawn.keys_held();
                if !shown.drawn_once && shown.drawn.root.is_some() {
                    shown.drawn_once = true;
                    told.extend(shown.told_shown.take());
                }
            }
            told.extend(shown.copied(&self.display));
            if shown.leaving.is_none() && !shown.hidden {
                if draws {
                    again |= shown.drawn.tell_focus(&mut shown.root, told);
                    shown.root.tell_laid_out(told);
                }
                told.extend(shown.output_told(&self.display));
                told.extend(shown.covered_told());
                if draws {
                    told.extend(shown.measured_told().into_iter().flatten());
                    shown.tell_access();
                }
            }
        }
        again
    }

    fn drawn(&self, shown: &[Shown<C::Message>]) {
        self.display.show_cursors();
        let window = shown.iter().find(|shown| {
            shown.leaving.is_none()
                && !shown.hidden
                && matches!(shown.surface, Shell::Window { .. })
        });
        if let Some(window) = window
            && let Some(present) = self.presenting.take()
        {
            self.display
                .activate(present.token, window.surface.showing().wl_surface());
        }
        let showing = shown
            .iter()
            .any(|shown| shown.leaving.is_none() && !shown.hidden);
        if self.showing.replace(showing) != showing
            && let Some(changed) = &*self.on_showing.borrow()
        {
            changed(showing);
        }
    }

    fn carry(
        &self,
        state: &mut State<C>,
        lifts: Vec<(Lift<C::Message>, WlSurface)>,
        more: bool,
        messages: &mut Vec<C::Message>,
    ) {
        for (lift, origin) in lifts {
            match Carrying::lift(&self.display, lift, &origin, &mut state.typesetter) {
                Ok(carrying) => state.carrying.push(carrying),
                Err(ended) => messages.extend(ended),
            }
        }
        // Turned down after it was taken up, as it may be let go of in the
        // same breath; and ended only once the input heard before the end
        // is taken, which may be the press let go of as it was turned down.
        let (ended, carrying) = std::mem::take(&mut state.carrying)
            .into_iter()
            .partition::<Vec<_>, _>(|carrying| {
                carrying.turned_down.get() || (!more && carrying.lifted.ended())
            });
        state.carrying = carrying;
        for carrying in ended {
            if carrying.turned_down.get() {
                messages.extend(carrying.refused);
                self.display.turned_down(carrying.lifted);
            } else {
                messages.extend(carrying.ended);
            }
        }
    }

    fn accessed(self: &Rc<Self>, key: Key, request: Request) {
        if let Request::Act(request) = request {
            let mut state = self.state.borrow_mut();
            let Some(shown) = state
                .shown
                .iter_mut()
                .find(|shown| shown.key == key && shown.leaving.is_none())
            else {
                return;
            };
            match access::act(&shown.root, &request) {
                Some(Asked::Told(message)) => self.inbox.borrow_mut().push(message),
                Some(Asked::Focus(id)) => shown.drawn.focus.focus_on(id),
                Some(Asked::Open(id, told)) => {
                    self.inbox.borrow_mut().extend(told);
                    shown.root.open_popover(id, false);
                }
                Some(Asked::Picked(message, anchor)) => {
                    let inbox = &mut *self.inbox.borrow_mut();
                    inbox.push(message);
                    shown.drawn.close(&mut shown.root, anchor, inbox);
                }
                None => return,
            }
        }
        // A tree asked for goes to the adapter as the surfaces are drawn.
        if let Some(shown) = self
            .state
            .borrow_mut()
            .shown
            .iter_mut()
            .find(|shown| shown.key == key)
        {
            shown.access_stale = true;
        }
        schedule(self);
    }

    fn ask_display(&self, clips: Vec<Clip>, felt: Vec<Haptic>) {
        for clip in clips {
            match clip {
                Clip::Paste(_) => self.display.paste(),
                Clip::Copy(text) => self.display.copy(text),
            }
        }
        for feel in felt {
            self.display.feel(feel);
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

#[expect(
    clippy::too_many_lines,
    reason = "a surface shown starts with a field for all it is told"
)]
fn describe<M: 'static>(
    display: &Display,
    asked: &async_channel::Sender<(Key, Request)>,
    shown: &mut Vec<Shown<M>>,
    surfaces: Vec<Surface<M>>,
    typesetter: &mut Typesetter,
    told: &mut Vec<M>,
) {
    for shown in shown.iter_mut() {
        shown.access_stale = true;
    }
    let (mut leaving, staying): (Vec<_>, Vec<_>) = std::mem::take(shown)
        .into_iter()
        .partition(|shown| shown.leaving.is_some() && !shown.hidden);
    let mut kept: Vec<Option<Shown<M>>> = staying.into_iter().map(Some).collect();
    let mut made = false;
    for described in surfaces {
        // One the compositor closed, as its output went, is made again.
        let found = kept.iter_mut().find(|kept| {
            kept.as_ref().is_some_and(|kept| {
                kept.key == described.key && kept.surface.keeps(&described.role)
            })
        });
        if let Some(mut kept) = found.and_then(Option::take) {
            let hidden = described.hidden;
            kept.update(described);
            kept.hide(hidden, told);
            shown.push(kept);
            continue;
        }
        // One fading out under its key comes back as it fades in, or gives
        // way at once to one there at once.
        if let Some(at) = leaving
            .iter()
            .position(|going| going.key == described.key && going.surface.keeps(&described.role))
        {
            let mut going = leaving.swap_remove(at);
            if described.fading.is_some_and(|fading| fading.coming) {
                going.come_back();
                going.update(described);
                shown.push(going);
                continue;
            }
            told.extend(going.told_gone.take());
        }
        let mut root = Node::new(described.root);
        let Some(surface) = Shell::make(
            display,
            described.role,
            described.copied,
            &mut root,
            typesetter,
            described.hidden,
        ) else {
            continue;
        };
        if let Some(made) = &described.made {
            told.push(made(surface.showing().wl_surface().clone()));
        }
        made = true;
        let access = (!matches!(surface, Shell::Copy { .. }))
            .then(|| access::Window::new(described.key, asked));
        shown.push(Shown {
            key: described.key,
            surface,
            root,
            gone: Vec::new(),
            fading: described.fading,
            told_shown: described.shown,
            drawn_once: false,
            told_gone: described.gone,
            told_output: described.output,
            output: None,
            told_mobile: described.mobile,
            mobile: None,
            told_covered: described.covered,
            covered: false,
            told_behind: described.behind,
            behind: None,
            told_tint: described.tint,
            tint: None,
            told_measured: described.measured_over,
            tinting: None,
            gauged: None,
            told_close: described.close,
            told_state: described.state,
            state: None,
            told_shortcuts: described.shortcuts,
            access,
            access_keyboard: None,
            access_stale: true,
            access_told: None,
            leaving: None,
            fading_out: false,
            left: false,
            hidden: described.hidden,
            drawn: Drawn::default(),
        });
    }
    for mut going in kept.into_iter().flatten() {
        let drawn = going.drawn.root.is_some() && !going.surface.closed();
        // Hidden, it was told gone as it hid, or never showed.
        let hidden = std::mem::take(&mut going.hidden);
        if going.fading.is_some()
            && drawn
            && let Shell::Layer {
                options, surface, ..
            } = &mut going.surface
        {
            options.keyboard = KeyboardInteractivity::None;
            surface.let_go();
            going.leaving = Some(going.drawn.ids.cookie());
            shown.push(going);
        } else if !hidden {
            told.extend(going.told_gone);
        }
    }
    shown.extend(leaving);
    // Configured before this draw, as a layer shell client does, a surface
    // shows with its first frame, not a turn of the main loop after the
    // compositor arranged it.
    if made {
        display.roundtrip();
    }
}

fn leave<M: 'static>(shown: &mut Vec<Shown<M>>, told: &mut Vec<M>) -> bool {
    let mut hid = false;
    for hiding in shown.iter_mut().filter(|shown| shown.left && shown.hidden) {
        hiding.leaving = None;
        hiding.fading_out = false;
        hiding.left = false;
        told.extend(hiding.told_gone.take());
        hid = true;
    }
    let (left, staying) = std::mem::take(shown)
        .into_iter()
        .partition(|shown| shown.left);
    *shown = staying;
    told.extend(
        left.into_iter()
            .filter_map(|shown: Shown<M>| shown.told_gone),
    );
    hid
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

fn least<M>(
    options: &WindowOptions,
    root: &mut Node<M>,
    typesetter: &mut Typesetter,
) -> (u32, u32) {
    let (mut width, mut height) = options.least;
    if width == 0 {
        width = whole(root.measure(Axis::Across, None, typesetter).0);
    }
    if height == 0 {
        height = whole(root.measure(Axis::Down, Some(width as f32), typesetter).0);
    }
    (width, height)
}

fn chosen<M>(
    options: &WindowOptions,
    least: (u32, u32),
    root: &mut Node<M>,
    typesetter: &mut Typesetter,
) -> (u32, u32) {
    let (mut width, mut height) = options.size;
    if width == 0 {
        width = whole(root.measure(Axis::Across, None, typesetter).1);
    }
    width = width.max(least.0);
    if height == 0 {
        height = whole(root.measure(Axis::Down, Some(width as f32), typesetter).1);
    }
    (width, height.max(least.1))
}

fn placement<M>(
    popover: &mut Popover<M>,
    anchor: Bounds,
    typesetter: &mut Typesetter,
) -> Placement {
    let width = whole(popover.root.measure(Axis::Across, None, typesetter).1);
    let height = popover
        .root
        .measure(Axis::Down, Some(width as f32), typesetter)
        .1;
    let (dx, dy) = popover.options.offset;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "offsets on a surface are well within i32"
    )]
    let (offset, gap) = (
        (dx.round() as i32, dy.round() as i32),
        popover.options.gap.round() as i32,
    );
    // Kept off on both sides, as the compositor flips it to the other
    // where it would not fit, but not its offset.
    let (x, y, w, h) = anchor;
    let anchor = match popover.side {
        Side::Top | Side::Bottom => (x, y - gap, w, h + 2 * gap),
        Side::Left | Side::Right => (x - gap, y, w + 2 * gap, h),
    };
    Placement {
        anchor,
        size: (width, whole(height)),
        side: popover.side,
        align: popover.options.align,
        offset,
    }
}
fn whole(size: f32) -> u32 {
    // Never 0, which asks to be stretched between edges it is not
    // anchored to.
    (size.ceil() as u32).max(1)
}

impl<M: 'static> Shown<M> {
    fn tell_access(&mut self) {
        let Some(window) = &mut self.access else {
            return;
        };
        let (role, name) = self.surface.named();
        let mut popups = Vec::new();
        let mut open = &self.drawn.popups;
        // A popup takes the keyboard from the surface it opens from.
        let mut keyboard = self.drawn.focus.has_keyboard();
        while let Some(popup) = open.last() {
            popups.push((popup.anchor, popup.drawn.focus.focused()));
            keyboard |= popup.drawn.focus.has_keyboard();
            open = &popup.drawn.popups;
        }
        let focus = access::focus_of(self.drawn.focus.focused(), popups);
        let mut origins = Vec::new();
        popup_origins(&self.drawn.popups, 0, (0.0, 0.0), &mut origins);
        let sent = self.drawn.take_sent();
        let told = Some((focus, origins));
        if std::mem::take(&mut self.access_stale) || sent || told != self.access_told {
            let root = &self.root;
            let origins = told.as_ref().map_or(&[][..], |(_, origins)| origins);
            window.update(|| access::tree(root, (role, &name), focus, origins));
            self.access_told = told;
        }
        if self.access_keyboard.replace(keyboard) != Some(keyboard) {
            window.focused(keyboard);
        }
    }

    fn covered_told(&mut self) -> Option<M> {
        let tell = self.told_covered.as_ref()?;
        let Shell::Layer { surface, .. } = &self.surface else {
            return None;
        };
        let covered = surface.covered();
        (self.covered != covered).then(|| {
            self.covered = covered;
            tell(covered)
        })
    }

    /// Keeps what is behind a layer measured over all of it while its
    /// component wants to be told, and what it is told of it, as that
    /// changes.
    fn behind_told(&mut self) -> Option<M> {
        let Shell::Layer { surface, .. } = &self.surface else {
            return None;
        };
        let wanted = self
            .told_behind
            .as_ref()
            .and_then(|_| surface.size())
            .map(|size| measured(size, self.told_measured));
        if wanted != self.gauged {
            surface.gauge(wanted);
            self.gauged = wanted;
            self.behind = None;
        }
        let tell = self.told_behind.as_ref()?;
        let light = surface.behind()?;
        (self.behind != Some(light)).then(|| {
            self.behind = Some(light);
            tell(light as f32 / 255.0)
        })
    }

    fn measured_told(&mut self) -> [Option<M>; 2] {
        [self.behind_told(), self.tint_told()]
    }

    fn tint_told(&mut self) -> Option<M> {
        let Shell::Layer { surface, .. } = &self.surface else {
            return None;
        };
        let wanted = self.told_tint.as_ref().and_then(|&(below, _)| {
            let (width, height) = measured(surface.size()?, self.told_measured);
            Some((width, height, below))
        });
        if wanted != self.tinting {
            surface.tint(wanted);
            self.tinting = wanted;
            self.tint = None;
        }
        let (_, tell) = self.told_tint.as_ref()?;
        let tint = surface.tinted()?;
        (self.tint != Some(tint)).then(|| {
            self.tint = Some(tint);
            #[expect(clippy::cast_precision_loss, reason = "a channel of 255")]
            tell(match tint {
                Tint::Window([red, green, blue]) => {
                    Some([red, green, blue, 255].map(|channel| channel as f32 / 255.0))
                }
                Tint::None => None,
            })
        })
    }

    fn went_on(&mut self, display: &Display) -> Option<M> {
        let tell = self.told_output.as_ref()?;
        let Shell::Layer { surface, .. } = &self.surface else {
            return None;
        };
        let name = display.output_name(&surface.output()?)?;
        if self.output.as_ref() == Some(&name) {
            return None;
        }
        self.output = Some(name.clone());
        Some(tell(name))
    }

    fn output_told(&mut self, display: &Display) -> impl Iterator<Item = M> + use<M> {
        let went = self.went_on(display);
        went.into_iter().chain(self.mobile_told(display))
    }

    fn mobile_told(&mut self, display: &Display) -> Option<M> {
        let tell = self.told_mobile.as_ref()?;
        let output = match &self.surface {
            Shell::Layer { surface, .. } => surface.output(),
            Shell::Window { surface, .. } => surface.output(),
            Shell::Lock { .. } | Shell::Copy { .. } => None,
        }?;
        let mobile = display.mobile(&output);
        if self.mobile == Some(mobile) {
            return None;
        }
        self.mobile = Some(mobile);
        Some(tell(mobile))
    }

    fn window_told(&mut self) -> Vec<M>
    where
        M: Clone,
    {
        let Shell::Window { surface, .. } = &self.surface else {
            return Vec::new();
        };
        let mut told = Vec::new();
        surface.keep_shortcuts(self.told_shortcuts.is_some());
        if let Some(held) = surface.take_shortcuts_taken_back()
            && let Some(taken_back) = &self.told_shortcuts
        {
            told.push(taken_back(held));
        }
        if surface.take_close_asked() {
            told.extend(self.told_close.clone());
        }
        let state = surface.state();
        if self.state != Some(state) {
            self.state = Some(state);
            told.extend(self.told_state.as_ref().map(|changed| changed(state)));
        }
        told
    }

    fn ask_window(&mut self, display: &Display) {
        let mut asks = std::mem::take(&mut self.drawn.fingers.asks);
        asks.retain(|ask| {
            let WindowAsk::LaunchFrom(icon) = *ask else {
                return true;
            };
            if let Some((_, serial)) = display.pressed() {
                self.surface.showing().launch_from(serial, icon);
            }
            false
        });
        if let Shell::Layer { surface, .. } = &self.surface {
            for ask in asks {
                let Some((seat, serial)) = display.pressed() else {
                    continue;
                };
                match ask {
                    WindowAsk::PullShut => surface.pull_shut(&seat, serial),
                    WindowAsk::PullOpen(pulled) => surface.pull_open(&seat, serial, pulled),
                    _ => continue,
                }
                display.flush();
            }
            return;
        }
        let Shell::Window { surface, .. } = &self.surface else {
            return;
        };
        if asks.is_empty() {
            return;
        }
        for ask in asks {
            match ask {
                WindowAsk::PullShut | WindowAsk::PullOpen(_) | WindowAsk::LaunchFrom(_) => {}
                WindowAsk::Move => {
                    if let Some((seat, serial)) = display.pressed() {
                        surface.start_move(&seat, serial);
                    }
                }
                WindowAsk::Control(WindowControl::Maximize) => surface.toggle_maximized(),
                WindowAsk::Control(WindowControl::Minimize) => surface.minimize(),
                WindowAsk::Menu(x, y) => {
                    if let Some((seat, serial)) = display.pressed() {
                        surface.show_menu(&seat, serial, (x, y));
                    }
                }
            }
        }
        display.flush();
    }

    fn copied(&mut self, display: &Display) -> Option<M> {
        let Shell::Copy { surface, copied } = &mut self.surface else {
            return None;
        };
        copied.as_ref()?;
        let result = if surface.asked() {
            surface.take_copied()?
        } else if self.drawn.root.is_some() && self.drawn.pictures.read(display) {
            surface.copy().err().map(Err)?
        } else {
            return None;
        };
        copied.take().map(|copied| copied(result))
    }

    fn update(&mut self, described: Surface<M>) {
        self.root.update(described.root, &mut self.gone);
        self.fading = described.fading;
        if !self.drawn_once {
            self.told_shown = described.shown;
        }
        self.told_gone = described.gone;
        self.told_output = described.output;
        self.told_mobile = described.mobile;
        self.told_covered = described.covered;
        self.told_behind = described.behind;
        self.told_tint = described.tint;
        self.told_measured = described.measured_over;
        self.told_close = described.close;
        self.told_state = described.state;
        self.told_shortcuts = described.shortcuts;
        match (&mut self.surface, described.role) {
            (Shell::Layer { options, .. }, Role::Layer(mut layer)) => {
                if described.hidden {
                    layer.keyboard = KeyboardInteractivity::None;
                }
                *options = layer;
            }
            (Shell::Window { options, .. }, Role::Window(described)) => *options = described,
            _ => {}
        }
    }

    fn hide(&mut self, hidden: bool, told: &mut Vec<M>) {
        if std::mem::replace(&mut self.hidden, hidden) == hidden {
            return;
        }
        if !hidden {
            self.come_back();
            return;
        }
        if let Shell::Layer { surface, .. } = &self.surface {
            surface.let_go();
        }
        let drawn = self.drawn.root.is_some() && !self.surface.closed();
        if self.fading.is_some() && drawn {
            self.leaving = Some(self.drawn.ids.cookie());
        } else if drawn {
            told.extend(self.told_gone.take());
        }
    }

    fn come_back(&mut self) {
        self.leaving = None;
        self.fading_out = false;
        self.left = false;
        if let Shell::Layer { sent, surface, .. } = &self.surface {
            surface.take_back(sent.passive);
        }
    }

    fn size(&mut self, typesetter: &mut Typesetter) -> Option<(u32, u32)> {
        Some(match &mut self.surface {
            Shell::Layer {
                options,
                sent,
                surface,
            } => {
                let sizing = sized(options, &mut self.root, typesetter);
                if sizing != *sent {
                    surface.reconfigure(sent, &sizing);
                    *sent = sizing;
                }
                let configured = surface.size()?;
                (
                    if sent.size.0 == 0 {
                        configured.0
                    } else {
                        sent.size.0
                    },
                    if sent.size.1 == 0 {
                        configured.1
                    } else {
                        sent.size.1
                    },
                )
            }
            Shell::Lock { surface, .. } => Showing::size(surface)?,
            Shell::Copy { surface, .. } => surface.sized().0,
            Shell::Window {
                options,
                sent,
                chosen: kept,
                surface,
            } => {
                let least = least(options, &mut self.root, typesetter);
                if options != sent || self.drawn.size.is_none() {
                    surface.reconfigure(sent, options, least);
                    *sent = options.clone();
                }
                let configured = surface.configured()?;
                let picked =
                    *kept.get_or_insert_with(|| chosen(options, least, &mut self.root, typesetter));
                let size = (
                    if configured.0 == 0 {
                        picked.0
                    } else {
                        configured.0
                    },
                    if configured.1 == 0 {
                        picked.1
                    } else {
                        configured.1
                    },
                );
                surface.set_geometry(size);
                let room = surface.frame_room();
                (size.0 + 2 * room, size.1 + 2 * room)
            }
        })
    }

    /// Whether it is drawn now: the compositor showed what it last
    /// committed, it was never drawn, it has something to commit at once,
    /// or keys wait for it. Otherwise the component wakes once the
    /// compositor has shown that, and draws it then.
    fn draws_now(&self) -> bool {
        let showing = self.surface.showing();
        if showing.take_frame()
            || !self.drawn_once
            || showing.closed()
            || showing.pending()
            || self.drawn.keys_held()
        {
            return true;
        }
        showing.await_frame();
        false
    }

    fn draw(&mut self, display: &Display, typesetter: &mut Typesetter, style: &Style) {
        if self.surface.closed() {
            return;
        }
        let Some(size) = self.size(typesetter) else {
            return;
        };
        let shows = !self.hidden || self.leaving.is_some();
        let parent = match &self.surface {
            _ if !shows => None,
            Shell::Layer { surface, .. } => Some(Parent::Layer(surface)),
            Shell::Window { surface, .. } => Some(Parent::Window(surface)),
            Shell::Lock { .. } | Shell::Copy { .. } => None,
        };
        let solid = match &self.surface {
            Shell::Layer { sent, surface, .. }
                if sent.passive && self.leaving.is_none() && !self.hidden =>
            {
                Some(surface)
            }
            _ => None,
        };
        // A window framed by the toolkit itself shows its view inside the
        // room for its shadow.
        let room = match &self.surface {
            Shell::Window { surface, .. } => surface.frame_room(),
            _ => 0,
        };
        let on = On {
            surface: self.surface.showing(),
            parent,
            size,
            content: Place {
                x: room as f32,
                y: room as f32,
                width: size.0.saturating_sub(2 * room) as f32,
                height: size.1.saturating_sub(2 * room) as f32,
            },
            solid,
            shows,
        };
        let fade = match (self.fading, self.leaving) {
            (Some(fading), Some(cookie)) => Some(Fade::Out(fading.spring, cookie, fading.zoom)),
            (Some(fading), None) if self.hidden => Some(Fade::Gone(fading.zoom)),
            (Some(fading), None) => fading
                .coming
                .then_some(Fade::In(fading.spring, fading.zoom)),
            (None, _) => None,
        };
        let faded = self.drawn.draw(
            on,
            &mut self.root,
            &mut self.gone,
            fade,
            display,
            typesetter,
            style,
        );
        if self.leaving.is_some() && !self.fading_out {
            self.fading_out = true;
            self.left = !faded;
        }
    }
}

fn popup_origins(
    popups: &[Popup],
    space: u32,
    card: (f32, f32),
    origins: &mut Vec<(u32, (f32, f32))>,
) {
    for popup in popups {
        let (Some((x, y, _, _)), Some((room, _, _))) = (popup.surface.placed(), popup.shaped)
        else {
            continue;
        };
        let at = (card.0 + x as f32, card.1 + y as f32);
        let inner = access::popup_space(space, Some(popup.anchor));
        origins.push((inner, (at.0 - room.left as f32, at.1 - room.top as f32)));
        popup_origins(&popup.drawn.popups, inner, at, origins);
    }
}

struct Heard<'a, M> {
    now: Instant,
    typesetter: &'a mut Typesetter,
    told: &'a mut Vec<M>,
    wakes: &'a mut Vec<Instant>,
    clips: &'a mut Vec<Clip>,
    lifts: &'a mut Vec<(Lift<M>, WlSurface)>,
    taking: &'a mut Option<bool>,
    more: &'a mut bool,
    felt: &'a mut Vec<Haptic>,
}

#[derive(Clone, Copy)]
struct On<'a> {
    surface: &'a dyn Showing,
    parent: Option<Parent<'a>>,
    size: (u32, u32),
    content: Place,
    solid: Option<&'a LayerSurface>,
    shows: bool,
}

impl Drawn {
    fn dismiss<M: Clone>(&mut self, root: &mut Node<M>, told: &mut Vec<M>) -> Vec<NodeId> {
        let mut anchors = Vec::new();
        let mut owned = Vec::new();
        for popup in self.popups.iter_mut().filter(|popup| !popup.dismissed) {
            let Some(popover) = popover(root, popup.anchor) else {
                continue;
            };
            if popover.options.owned {
                owned.push(popup.anchor);
            } else if let Some(dismissed) = popover.options.dismissed.clone() {
                popup.dismissed = true;
                told.push(dismissed);
                anchors.push(popup.anchor);
            }
        }
        for anchor in owned {
            if self.close(root, anchor, told) {
                anchors.push(anchor);
            }
        }
        anchors
    }

    fn close<M: Clone>(&mut self, root: &mut Node<M>, anchor: NodeId, told: &mut Vec<M>) -> bool {
        if !anchor_of(root, anchor).is_some_and(|node| node.close_popover(told)) {
            return false;
        }
        self.popups.retain(|popup| popup.anchor != anchor);
        true
    }

    fn open_pressed<M>(&mut self, root: &mut Node<M>) -> bool {
        let mut opened = std::mem::take(&mut self.fingers.pressed.opened);
        opened.append(&mut self.focus.pressed.opened);
        let mut any = false;
        for id in opened {
            any |= root.open_popover(id, false);
        }
        any
    }

    fn route<M: Clone>(&mut self, input: &Input, root: &mut Node<M>, heard: &mut Heard<'_, M>) {
        let typesetter = &mut *heard.typesetter;
        match input {
            Input::Focused(on) => self.focus.keyboard(*on),
            Input::Key(keystroke) => {
                let clip = self.focus.key(root, keystroke, typesetter, heard.told);
                if let Some(Clip::Paste(id)) = clip {
                    self.pasting = Some(id);
                }
                heard.clips.extend(clip);
            }
            Input::Pasted(pasted) => {
                if let Some(id) = self.pasting.take() {
                    self.focus.paste(root, id, pasted, heard.told);
                }
            }
            Input::Typing(object) => {
                self.text_input.entered(root, object.clone(), typesetter);
            }
            Input::Composed { composed, current } => {
                self.text_input.composed(*current);
                self.focus.compose(root, composed.clone(), heard.told);
            }
            &Input::Down { by, x, y, .. } => {
                if self
                    .focus
                    .pressed(root, (x, y), by == Finger::Pointer, typesetter)
                {
                    self.text_input.pressed();
                }
            }
            &Input::Moved {
                by: Finger::Pointer,
                x,
                y,
            } => self.focus.pointed(root, (x, y), typesetter),
            Input::Up {
                by: Finger::Pointer,
            } => {
                self.closed_by_press = false;
                self.focus.let_go();
            }
            Input::Left => self.focus.let_go(),
            &Input::Secondary { x, y } => {
                heard.told.extend(input::secondary(root, x, y));
                self.fingers.secondary_on_window(root, (x, y));
            }
            // The secondary button closing a menu opens the one under
            // it, as it would have with none open.
            &Input::SecondaryUp { x, y } => {
                if std::mem::take(&mut self.closed_by_press) {
                    heard.told.extend(input::secondary(root, x, y));
                }
            }
            &Input::Middle { x, y } => {
                heard.told.extend(input::middle(root, (x, y)));
            }
            Input::DragData(carry) => {
                *heard.taking = Some(self.fingers.carried(root, carry, heard.now, heard.told));
            }
            _ => {}
        }
    }

    fn menu_bar<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        input: &Input,
        told: &mut Vec<M>,
    ) -> Option<Vec<NodeId>> {
        // A press beside a menu open from the surface closes it, and
        // does nothing else.
        let pressed = matches!(
            input,
            Input::Down { .. } | Input::Secondary { .. } | Input::Middle { .. }
        );
        let open: Vec<NodeId> = self
            .popups
            .iter()
            .filter(|popup| !popup.dismissed)
            .map(|popup| popup.anchor)
            .collect();
        // The press that follows the pointer onto a view whose menu it
        // opened, as a click there, leaves that menu open.
        let hovered = if pressed {
            self.hovered_open.take()
        } else {
            None
        };
        if let (Some(hovered), Input::Down { x, y, .. }) = (hovered, input)
            && open.contains(&hovered)
            && input::drawn_as(root, (*x, *y)) == Some(hovered)
        {
            self.closed_by_press = true;
            return None;
        }
        let closed = if pressed {
            self.dismiss(root, told)
        } else {
            Vec::new()
        };
        // As on a menu bar, the pointer coming onto another view that
        // opens a menu while one is open goes on to that one's.
        if let Input::Moved {
            by: Finger::Pointer,
            x,
            y,
        } = *input
            && !open.is_empty()
            && let Some((drawn_as, next)) = input::other_menu(root, (x, y), &open)
        {
            self.dismiss(root, told);
            told.push(next);
            self.hovered_open = drawn_as;
        }
        Some(closed)
    }

    fn keys_to_menu(&self, inputs: Vec<(Input, Instant)>) -> Vec<(Input, Instant)> {
        let Some(menu) = self
            .popups
            .iter()
            .rev()
            .find(|popup| popup.grabs && !popup.dismissed && !popup.surface.closed())
        else {
            return inputs;
        };
        let (keys, rest): (Vec<_>, Vec<_>) = inputs
            .into_iter()
            .partition(|(input, _)| matches!(input, Input::Key(_)));
        let mut handed = Vec::new();
        if self.focus.has_keyboard() && !menu.drawn.focus.has_keyboard() {
            handed.push((Input::Focused(true), Instant::now()));
        }
        handed.extend(keys);
        if !handed.is_empty() {
            menu.surface.put_back(handed);
        }
        rest
    }

    fn take<M: Clone>(
        &mut self,
        surface: &dyn Showing,
        (root, gone): (&mut Node<M>, &mut Vec<Node<M>>),
        escaped: Option<&M>,
        heard: &mut Heard<'_, M>,
    ) -> Vec<u32> {
        let settled = surface.take_settled();
        for &cookie in &settled {
            root.settle(cookie, gone);
        }
        self.picked = false;
        self.escaped = false;
        // Told before the input that follows, which may open another.
        let mut owned = Vec::new();
        for popup in &mut self.popups {
            if popup.surface.closed() && !popup.dismissed {
                popup.dismissed = true;
                match popover(root, popup.anchor) {
                    Some(popover) if popover.options.owned => owned.push(popup.anchor),
                    Some(popover) => heard.told.extend(popover.options.dismissed.clone()),
                    None => {}
                }
            }
        }
        for anchor in owned {
            self.close(root, anchor, heard.told);
        }
        let mut inputs = self.keys_to_menu(surface.take_input()).into_iter();
        let drawn_for_keys = std::mem::take(&mut self.keys) == KeysHeld::Drawn;
        while let Some((input, at)) = inputs.next() {
            if matches!(input, Input::Key(_) | Input::Composed { .. })
                && !drawn_for_keys
                && focus::awaits_drawing(root)
            {
                surface.put_back(std::iter::once((input, at)).chain(inputs).collect());
                self.keys = KeysHeld::ForDrawing;
                break;
            }
            let telling = heard.told.len();
            let Some(closed) = self.menu_bar(root, &input, heard.told) else {
                continue;
            };
            if closed.is_empty() {
                if let Input::Down { x, y, .. }
                | Input::Secondary { x, y }
                | Input::Middle { x, y } = input
                {
                    input::pressed_within(root, input::Frame::SURFACE, (x, y), heard.told);
                }
                self.route(&input, root, heard);
                if let Input::Key(keystroke) = &input
                    && keystroke.pressed
                    && keystroke.keysym == Keysym::Escape
                    && heard.told.len() == telling
                {
                    self.escaped = true;
                    heard.told.extend(escaped.cloned());
                }
                let mut lifts = Vec::new();
                if let Some(long) = self
                    .fingers
                    .take(root, &input, at, heard.now, heard.told, &mut lifts)
                {
                    heard.wakes.push(long);
                }
                let origin = surface.wl_surface();
                heard
                    .lifts
                    .extend(lifts.into_iter().map(|lift| (lift, origin.clone())));
                self.picked |= std::mem::take(&mut self.fingers.pressed.picked)
                    | std::mem::take(&mut self.focus.pressed.picked);
            } else {
                self.closed_by_press = true;
                heard
                    .wakes
                    .extend(self.fingers.rest(root, &input, heard.now));
                // A press on another view that opens a menu goes on to that
                // one's at once, as on a menu bar; one on the view whose
                // menu it closed only closes it.
                if let Input::Down {
                    by: Finger::Pointer,
                    x,
                    y,
                    ..
                } = input
                {
                    heard.told.extend(
                        input::other_menu(root, (x, y), &closed).map(|(_, pressed)| pressed),
                    );
                }
            }
            // What comes after input the component is told of, or that
            // opened a popover, goes to its views as they are once it has
            // changed them, as a key typed after Enter moved the focus.
            let opened = self.open_pressed(root);
            if (heard.told.len() > telling || opened) && inputs.len() > 0 {
                surface.put_back(inputs.collect());
                *heard.more = true;
                break;
            }
        }
        let held = self.fingers.tick(root, heard.now, heard.told);
        heard.wakes.extend(held);
        heard.felt.append(&mut self.fingers.felt);
        self.take_popups(root, heard);
        settled
    }

    fn take_popups<M: Clone>(&mut self, root: &mut Node<M>, heard: &mut Heard<'_, M>) {
        let mut closing = Vec::new();
        for popup in &mut self.popups {
            if let Some(popover) = popover(root, popup.anchor) {
                // Escape closes a menu, as a press beside it does.
                let owned = popover.options.owned;
                let escaped = popover.options.dismissed.clone().filter(|_| !owned);
                popup.drawn.take(
                    &popup.surface,
                    (&mut popover.root, &mut popover.gone),
                    escaped.as_ref(),
                    heard,
                );
                if owned && (popup.drawn.picked || popup.drawn.escaped) {
                    closing.push(popup.anchor);
                }
                let placed = popup.surface.placed();
                if placed.is_some() && placed != popup.told {
                    popup.told = placed;
                    if let (Some((x, y, width, height)), Some(tell)) =
                        (placed, &popover.options.placed)
                    {
                        let (left, top, _, _) = popup.placement.anchor;
                        heard.told.push(tell(Placed {
                            x: (x - left) as f32,
                            y: (y - top) as f32,
                            width: width as f32,
                            height: height as f32,
                        }));
                    }
                }
            }
        }
        for anchor in closing {
            self.close(root, anchor, heard.told);
        }
    }

    fn keys_held(&self) -> bool {
        self.keys == KeysHeld::ForDrawing || self.popups.iter().any(|popup| popup.drawn.keys_held())
    }

    fn take_sent(&mut self) -> bool {
        let mut sent = std::mem::take(&mut self.sent);
        for popup in &mut self.popups {
            sent |= popup.drawn.take_sent();
        }
        sent
    }

    /// Tells the views reading the focus on the surface and its popups,
    /// in `told`, where it went since they were last told: whether it moved
    /// since it was marked.
    fn tell_focus<M>(&mut self, root: &mut Node<M>, told: &mut Vec<M>) -> bool {
        let mut moved = self.focus.tell(root, told);
        for popup in &mut self.popups {
            if let Some(popover) = popover(root, popup.anchor) {
                moved |= popup.drawn.tell_focus(&mut popover.root, told);
            }
        }
        moved
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "what is drawn, where, and with what"
    )]
    fn draw<M: 'static>(
        &mut self,
        on: On<'_>,
        root: &mut Node<M>,
        gone: &mut Vec<Node<M>>,
        fade: Option<Fade>,
        display: &Display,
        typesetter: &mut Typesetter,
        style: &Style,
    ) -> bool {
        let (width, height) = on.size;
        if self.keys == KeysHeld::ForDrawing {
            self.keys = KeysHeld::Drawn;
        }
        self.focus.allocate(root, on.content, typesetter);
        if let Some(layer) = on.solid {
            let mut solid = Vec::new();
            input::solid(root, Frame::SURFACE, &mut solid);
            layer.reach_solid(solid);
        }
        self.fingers.mark(root);
        if self.focus.mark(root) {
            self.focus.allocate(root, on.content, typesetter);
        }
        if self.text_input.tell(root, &self.focus, typesetter) {
            display.flush();
        }
        let mut edits = Vec::new();
        if self.size != Some(on.size) {
            edits.push(Edit::Size { width, height });
            self.size = Some(on.size);
        }
        let faded = {
            let mut fonts = display.shared().fonts.borrow_mut();
            let mut pictures = display.shared().pictures.borrow_mut();
            let mut asking = picture::Asking {
                pictures: &mut pictures,
                asked: HashMap::new(),
            };
            let mut drawing = Drawing {
                typesetter: &mut *typesetter,
                fonts: &mut *fonts,
                pictures: &mut asking,
                ids: &mut self.ids,
                edits: &mut edits,
                signals: [style.success.color, style.warning.color, style.error.color],
                foreground: style.card.foreground,
                focus_ring: style.focus_ring(),
                selection: style.selection(),
                link: style.accent.color,
                bar_glass: style
                    .glass
                    .then(|| crate::controls::tier_glass(style, meridian_style::Tier::Bar)),
                transition: None,
                afresh: self.style.replace(*style) != Some(*style),
                sticky_top: 0.0,
            };
            for node in gone.drain(..) {
                drawing.forget(node);
            }
            let (drawn, faded) = drawing.root(root, fade);
            let drawn = on.shows.then_some(drawn);
            if self.root != drawn {
                edits.push(Edit::Root(drawn));
                self.root = drawn;
            }
            self.pictures.drawn(display, asking);
            faded
        };
        self.sent |= !edits.is_empty();
        if !edits.is_empty() || on.surface.pending() {
            on.surface.edit(&edits);
        }
        on.surface.want_cursor(self.fingers.cursor(root));
        self.ids.sent();
        let origin = (-on.content.x, -on.content.y);
        self.popovers(on.parent, origin, root, display, typesetter, style);
        faded
    }

    fn tooltips<M: 'static>(&self, root: &mut Node<M>, style: &Style) {
        if self.fingers.rests() {
            tooltips(root, style);
        }
    }

    fn popovers<M: 'static>(
        &mut self,
        parent: Option<Parent<'_>>,
        origin: (f32, f32),
        root: &mut Node<M>,
        display: &Display,
        typesetter: &mut Typesetter,
        style: &Style,
    ) {
        let Some(parent) = parent else {
            self.popups.clear();
            return;
        };
        self.tooltips(root, style);
        let mut anchors = Vec::new();
        let frame = Frame {
            x: origin.0,
            y: origin.1,
            scale: 1.0,
            top: None,
        };
        anchored(root, frame, &mut anchors);
        self.popups
            .retain(|popup| anchors.iter().any(|(anchor, _)| *anchor == popup.anchor));
        for (anchor, rect) in anchors {
            let Some(popover) = popover(root, anchor) else {
                continue;
            };
            let placement = placement(popover, rect, typesetter);
            let passive = popover.options.passive;
            let at = self.popups.iter().position(|popup| popup.anchor == anchor);
            let popup = if let Some(at) = at {
                let popup = &mut self.popups[at];
                if popup.placement != placement {
                    popup.surface.reposition(placement);
                    popup.placement = placement;
                }
                popup
            } else {
                // A new canvas: what the popover sent before was to another.
                popover.root.unsend();
                popover.gone.clear();
                // A menu opened from the keyboard holds it as one clicked
                // open does.
                let grabbing = (popover.options.dismissed.is_some() || popover.options.owned)
                    .then(|| display.last_input())
                    .flatten();
                let grabs = grabbing.is_some();
                let surface = PopupSurface::new(display, parent, placement, grabbing);
                self.popups.push(Popup {
                    anchor,
                    placement,
                    shaped: None,
                    told: None,
                    dismissed: false,
                    grabs,
                    drawn: Drawn::default(),
                    surface,
                });
                self.popups.last_mut().expect("just pushed")
            };
            if popup.surface.closed() {
                continue;
            }
            let Some(configured) = popup.surface.size() else {
                continue;
            };
            let size = (
                if configured.0 == 0 {
                    placement.size.0
                } else {
                    configured.0
                },
                if configured.1 == 0 {
                    placement.size.1
                } else {
                    configured.1
                },
            );
            let around = shadow_room(&popover.root);
            if popup.shaped != Some((around, size, passive)) {
                popup.surface.shape(around, size, passive);
                popup.shaped = Some((around, size, passive));
            }
            let on = On {
                surface: &popup.surface,
                parent: Some(Parent::Popup(&popup.surface)),
                size: (
                    size.0 + around.left + around.right,
                    size.1 + around.top + around.bottom,
                ),
                content: Place {
                    x: around.left as f32,
                    y: around.top as f32,
                    width: size.0 as f32,
                    height: size.1 as f32,
                },
                solid: None,
                shows: true,
            };
            popup.drawn.draw(
                on,
                &mut popover.root,
                &mut popover.gone,
                None,
                display,
                typesetter,
                style,
            );
        }
    }
}

/// What of a layer `size` large is measured, down to `over` from its top
/// where that is given.
fn measured((width, height): (u32, u32), over: Option<u32>) -> (u32, u32) {
    (width, over.map_or(height, |over| over.min(height)))
}

fn shadow_room<M>(node: &Node<M>) -> Room {
    let Some(shadow) = node.look.box_shadow.filter(|shadow| !shadow.inset) else {
        return Room::default();
    };
    let reach = shadow.blur + shadow.spread;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a shadow reaches a few pixels, never below 0"
    )]
    let side = |toward: f32| (reach + toward).max(0.0).ceil() as u32;
    Room {
        top: side(-shadow.offset.y),
        right: side(shadow.offset.x),
        bottom: side(shadow.offset.y),
        left: side(-shadow.offset.x),
    }
}

fn popover<M>(node: &mut Node<M>, anchor: NodeId) -> Option<&mut Popover<M>> {
    let node = anchor_of(node, anchor)?;
    node.popover.as_deref_mut().or(node.tooltip.as_deref_mut())
}

fn anchor_of<M>(node: &mut Node<M>, anchor: NodeId) -> Option<&mut Node<M>> {
    if node
        .sent
        .group
        .as_ref()
        .is_some_and(|(id, _)| *id == anchor)
    {
        return Some(node);
    }
    node.children
        .iter_mut()
        .find_map(|child| anchor_of(child, anchor))
}

fn tooltips<M: 'static>(node: &mut Node<M>, style: &Style) {
    let tip = |text: &str| {
        let mut tip = controls::tooltip(text);
        tip.in_style(style);
        tip
    };
    let text = node
        .handlers
        .tooltip
        .as_ref()
        .filter(|_| node.rest == Some(Rest::Long) && node.popover.is_none());
    match (text, &mut node.tooltip) {
        (Some(text), Some(tooltip)) => {
            tooltip.root.update(tip(text), &mut tooltip.gone);
        }
        (Some(text), tooltip) => {
            *tooltip = Some(Popover::tooltip(tip(text)));
        }
        (None, tooltip) => *tooltip = None,
    }
    for child in &mut node.children {
        tooltips(child, style);
    }
    node.sum();
}

fn anchored<M>(node: &Node<M>, parent: Frame, anchors: &mut Vec<(NodeId, Bounds)>) {
    if !node.holds.anchors {
        return;
    }
    let frame = parent.of(node);
    if let (true, Some((id, _))) = (
        node.popover.is_some() || node.tooltip.is_some(),
        &node.sent.group,
    ) {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "places on a surface are well within i32"
        )]
        let rect = (
            frame.x.round() as i32,
            frame.y.round() as i32,
            (node.place.width * frame.scale).round() as i32,
            (node.place.height * frame.scale).round() as i32,
        );
        anchors.push((*id, rect));
    }
    let inner = frame.within(node);
    for child in node.children.iter().filter(|child| node.shown.shows(child)) {
        anchored(child, inner, anchors);
    }
}

impl<M> crate::meridian::LayerTold<M> for Surface<M> {
    fn on_covered(mut self, covered: impl Fn(bool) -> M + 'static) -> Self {
        self.covered = Some(Rc::new(covered));
        self
    }

    fn on_behind(mut self, behind: impl Fn(f32) -> M + 'static) -> Self {
        self.behind = Some(Rc::new(behind));
        self
    }

    fn on_tint(
        mut self,
        below: u32,
        tint: impl Fn(Option<meridian_style::Color>) -> M + 'static,
    ) -> Self {
        self.tint = Some((below, Rc::new(tint)));
        self
    }

    fn measured_over(mut self, height: u32) -> Self {
        self.measured_over = Some(height);
        self
    }
}
