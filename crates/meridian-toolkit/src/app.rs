//! Runtime state and low-level surface lifecycle for [`App`](crate::App) and
//! [`Component`](crate::surface::Component).
//!
//! Most applications implement [`App`](crate::App) and launch with
//! [`Program`](crate::Program). Implement [`Component`](crate::surface::Component)
//! when managing layer surfaces, session locks, or custom window chrome directly.

mod describe;
mod drawn;
mod runtime;
mod shown;

use std::{
    cell::{Cell, RefCell},
    fmt,
    hash::Hash,
    rc::{Rc, Weak},
    time::Instant,
};

use meridian_canvas::NodeId;
use meridian_motion::Spring;
use meridian_style::{Choices, Session, Style};
use meridian_text::Typesetter;

use wayland_client::protocol::wl_surface::WlSurface;

#[cfg(any(test, feature = "testing"))]
pub(crate) use self::drawn::anchor_of;
use self::{
    describe::{least, sized, whole},
    runtime::schedule,
};
pub use crate::sender::{Sender, Task, Timer};
use crate::{
    IntoView,
    access::{self, Request},
    carry::Lifted,
    display::Display,
    draw::Ids,
    focus::{Clip, Focus},
    haptics::Haptic,
    image::Pixels,
    input::{Fingers, Lift},
    lock::SessionLock,
    outputs::Output,
    picture,
    sender::Wake,
    subscription::{Subscribed, Subscription},
    surface::{
        Bounds, CopyError, CopySurface, IconSurface, KeyboardInteractivity, LayerOptions,
        LayerSurface, LockSurface, Parent, Placement, PopupSurface, Room, Showing, Tint,
        WindowOptions, WindowState, WindowSurface,
    },
    text_input::TextInput,
    tree::{Node, Place},
    view::{Axis, DragPreview, Key, MakesIcon, Modifiers, View},
};

/// Low-level multi-surface component for custom shells, panels, overlays, and
/// session locks; regular desktop applications implement [`App`](crate::App).
pub trait Component {
    /// What its views tell it, as they are used.
    type Message: Clone + 'static;

    /// Applies `message` to update the component's state.
    fn update(&mut self, message: Self::Message);

    /// Applies `message` and reports whether [`Self::view`] needs to run again.
    /// Override to return `false` for no-op messages.
    fn update_changed(&mut self, message: Self::Message) -> bool {
        self.update(message);
        true
    }

    /// Its surfaces, each with what it shows. Their views are painted in
    /// the style's paints and parts, which follow the style without being
    /// described again; `cx` tells the style for what else depends on it.
    fn view(&self, cx: &Context) -> Vec<Surface<Self::Message>>;

    /// The work that keeps running for it as it is, such as a clock while
    /// a call lasts: what the toolkit starts, keeps and stops after each
    /// update, by what each is made of.
    fn subscriptions(&self, _cx: &Context) -> Vec<Subscription<Self::Message>> {
        Vec::new()
    }

    /// The choices its style is made of, from the `session`'s: those, but
    /// for one that keeps a look of its own, as a screen always dark.
    fn choices(&self, session: Choices) -> Choices {
        session
    }

    #[doc(hidden)]
    fn poll_internal(&mut self) -> bool {
        false
    }
}

/// What a component's views are described in.
pub struct Context {
    pub(crate) style: Style,
    pub(crate) window: Option<WindowFacts>,
    pub(crate) size_read: Cell<bool>,
}

impl fmt::Debug for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context")
            .field("narrow", &self.narrow())
            .field("scale", &self.scale())
            .field("window_state", &self.window_state())
            .finish()
    }
}

#[derive(Clone, Default)]
pub(crate) struct WindowFacts {
    pub(crate) narrow: bool,
    pub(crate) scale: f32,
    pub(crate) size: Option<(f32, f32)>,
    pub(crate) state: WindowState,
    pub(crate) output: Option<Output>,
    pub(crate) sidebar_open: bool,
    pub(crate) sidebar_floating: bool,
    pub(crate) info_open: bool,
    pub(crate) info_floating: bool,
}

impl Context {
    pub(crate) const fn of(style: &Style) -> Self {
        Self {
            style: *style,
            window: None,
            size_read: Cell::new(false),
        }
    }

    /// The style its surfaces are drawn in.
    pub fn style(&self) -> &Style {
        &self.style
    }

    /// Whether an app's window is too narrow for a panel beside its
    /// page, which then shows one of them at a time; false for a
    /// component.
    pub fn narrow(&self) -> bool {
        self.window.as_ref().is_some_and(|window| window.narrow)
    }

    /// How many of its buffers' pixels a logical pixel of an app's window
    /// is, as the compositor last said; 1 before it says.
    pub fn scale(&self) -> f32 {
        self.window.as_ref().map_or(1.0, |window| window.scale)
    }

    /// How wide and tall an app's window was last laid out, once it
    /// has been.
    pub fn size(&self) -> Option<(f32, f32)> {
        self.size_read.set(true);
        self.window.as_ref().and_then(|window| window.size)
    }

    /// The compositor-reported state of an app's window.
    pub fn window_state(&self) -> WindowState {
        self.window
            .as_ref()
            .map(|window| window.state)
            .unwrap_or_default()
    }

    /// The display output the app's window is currently on, if known.
    pub fn output(&self) -> Option<&Output> {
        self.window
            .as_ref()
            .and_then(|window| window.output.as_ref())
    }

    /// Whether the compositor reports the window as suspended (hidden,
    /// minimized, or on another workspace).
    pub fn suspended(&self) -> bool {
        self.window_state().suspended
    }

    /// Whether the window is currently active.
    pub fn active(&self) -> bool {
        self.window_state().active
    }

    /// Whether the window is currently maximized.
    pub fn maximized(&self) -> bool {
        self.window_state().maximized
    }

    /// Whether the window is currently fullscreen.
    pub fn fullscreen(&self) -> bool {
        self.window_state().fullscreen
    }

    /// Whether the leading sidebar is currently visible.
    pub fn sidebar_open(&self) -> bool {
        self.window
            .as_ref()
            .is_some_and(|window| window.sidebar_open)
    }

    /// Whether the leading sidebar overlays the page (false when docked beside it).
    pub fn sidebar_floating(&self) -> bool {
        self.window
            .as_ref()
            .is_some_and(|window| window.sidebar_floating)
    }

    /// Whether the trailing info sidebar is currently visible.
    pub fn info_open(&self) -> bool {
        self.window.as_ref().is_some_and(|window| window.info_open)
    }

    /// Whether the trailing info sidebar overlays the page (false when docked beside it).
    pub fn info_floating(&self) -> bool {
        self.window
            .as_ref()
            .is_some_and(|window| window.info_floating)
    }
}

#[derive(Default)]
struct SurfaceRuns {
    close: Option<Rc<dyn Fn()>>,
    state: Option<Rc<dyn Fn(WindowState)>>,
    scale: Option<Rc<dyn Fn(f32)>>,
    output_info: Option<Rc<dyn Fn(Option<Output>)>>,
    made: Option<Box<dyn Fn(WlSurface)>>,
}

/// A surface showing `root`.
#[must_use]
pub struct Surface<M> {
    key: Key,
    role: Role,
    root: View<M>,
    fading: Option<Fading>,
    shown: Option<M>,
    gone: Option<M>,
    output: Option<OnOutput<M>>,
    output_info: Option<OnOutputInfo<M>>,
    scale: Option<OnScale<M>>,
    covered: Option<OnCovered<M>>,
    behind: Option<OnBehind<M>>,
    tint: Option<(u32, OnTint<M>)>,
    made: Option<OnMade<M>>,
    copied: Option<OnCopied<M>>,
    close: Option<M>,
    state: Option<OnState<M>>,
    shortcuts: Option<OnTakenBack<M>>,
    runs: SurfaceRuns,
    hidden: bool,
}

type OnState<M> = Rc<dyn Fn(WindowState) -> M>;

type OnTakenBack<M> = Rc<dyn Fn(Modifiers) -> M>;

type OnCopied<M> = Rc<dyn Fn(Result<Pixels, CopyError>) -> M>;

type OnOutput<M> = Rc<dyn Fn(String) -> M>;
type OnOutputInfo<M> = Rc<dyn Fn(Option<Output>) -> M>;
type OnScale<M> = Rc<dyn Fn(f32) -> M>;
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
    #[cfg(test)]
    pub(crate) fn into_root(self) -> View<M> {
        self.root
    }
    /// Fading in on `spring` as it first shows. A layer surface no longer
    /// described lets go of the keyboard, the pointer and fingers at once,
    /// and fades out on `spring` before it goes.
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
    pub fn hidden(mut self, hidden: bool) -> Self {
        self.hidden = hidden;
        self
    }

    /// Has the component told `message` once it is first drawn, for what
    /// is to change on it from how it first showed.
    pub fn on_shown(mut self, message: M) -> Self {
        self.shown = Some(message);
        self
    }

    /// Has the component told `message` once it is gone, no longer
    /// described: when it fades, after it faded out, by when the compositor
    /// has given the keyboard back to what had it.
    pub fn on_gone(mut self, message: M) -> Self {
        self.gone = Some(message);
        self
    }

    /// Has the component told what `made` makes of its Wayland surface,
    /// each time one is made for it: for what the compositor is told of
    /// a surface by protocols of its own.
    pub fn on_made(mut self, made: impl Fn(WlSurface) -> M + 'static) -> Self {
        self.made = Some(Box::new(made));
        self
    }

    /// Has the component told what `went` makes of the name of the
    /// output a layer surface shows on, each time it goes on another.
    pub fn on_output(mut self, went: impl Fn(String) -> M + 'static) -> Self {
        self.output = Some(Rc::new(went));
        self
    }

    /// Has the component told what `changed` makes of the window's active
    /// [`Output`], whenever it enters another output or that output changes.
    pub fn on_output_info(mut self, changed: impl Fn(Option<Output>) -> M + 'static) -> Self {
        self.output_info = Some(Rc::new(changed));
        self
    }

    /// Has the component told how many of its buffers' pixels a logical
    /// pixel of the surface is, once it shows and each time that changes.
    pub fn on_scale(mut self, changed: impl Fn(f32) -> M + 'static) -> Self {
        self.scale = Some(Rc::new(changed));
        self
    }

    /// Has the component told `message` when a window is asked to close,
    /// by the compositor or as the window it is a dialog of goes: it
    /// closes once no longer described.
    pub fn on_close(mut self, message: M) -> Self {
        self.close = Some(message);
        self
    }

    /// Has a window take every key, the compositor's shortcuts too, and its
    /// component told what `taken_back` makes of the modifiers held as the
    /// compositor takes them back, which it does on a shortcut of its own
    /// until the window is focused again.
    pub fn keeps_shortcuts(mut self, taken_back: impl Fn(Modifiers) -> M + 'static) -> Self {
        self.shortcuts = Some(Rc::new(taken_back));
        self
    }

    /// Has the component told what `changed` makes of how a window is,
    /// each time that changes.
    pub fn on_window_state(mut self, changed: impl Fn(WindowState) -> M + 'static) -> Self {
        self.state = Some(Rc::new(changed));
        self
    }

    pub(crate) fn on_close_run(mut self, run: Rc<dyn Fn()>) -> Self {
        self.runs.close = Some(run);
        self
    }

    pub(crate) fn on_window_state_run(mut self, run: impl Fn(WindowState) + 'static) -> Self {
        self.runs.state = Some(Rc::new(run));
        self
    }

    pub(crate) fn on_scale_run(mut self, run: impl Fn(f32) + 'static) -> Self {
        self.runs.scale = Some(Rc::new(run));
        self
    }

    pub(crate) fn on_output_info_run(mut self, run: impl Fn(Option<Output>) + 'static) -> Self {
        self.runs.output_info = Some(Rc::new(run));
        self
    }

    pub(crate) fn on_made_run(mut self, run: impl Fn(WlSurface) + 'static) -> Self {
        self.runs.made = Some(Box::new(run));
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
        output_info: None,
        scale: None,
        covered: None,
        behind: None,
        tint: None,
        made: None,
        copied: None,
        close: None,
        state: None,
        shortcuts: None,
        runs: SurfaceRuns::default(),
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
    let scale = (scale * 120.0).round().max(1.0) as u32;
    Surface {
        key: Key::of(key),
        role: Role::Copy(size, scale),
        root,
        fading: None,
        shown: None,
        gone: None,
        output: None,
        output_info: None,
        scale: None,
        covered: None,
        behind: None,
        tint: None,
        made: None,
        copied: Some(Rc::new(copied)),
        close: None,
        state: None,
        shortcuts: None,
        runs: SurfaceRuns::default(),
        hidden: false,
    }
}

#[cfg(any(test, feature = "testing"))]
pub(crate) struct LaidSurface<M> {
    pub(crate) key: Key,
    pub(crate) size: Option<(f32, f32)>,
    pub(crate) title: Option<String>,
    pub(crate) view: View<M>,
}

impl<M: 'static> Surface<M> {
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn laid_out(mut self, style: &Style) -> LaidSurface<M> {
        self.in_style(style);
        let (size, title) = match &self.role {
            Role::Layer(options) => (options.size, None),
            Role::Window(options) => (options.size, Some(options.title.clone())),
            Role::Copy(size, _) => (*size, None),
            Role::Lock(..) => ((0, 0), None),
        };
        let size = (size.0 > 0 && size.1 > 0).then_some((size.0 as f32, size.1 as f32));
        LaidSurface {
            key: self.key,
            size,
            title,
            view: self.root,
        }
    }

    fn in_style(&mut self, style: &Style) {
        self.root.in_style(style);
        if let Role::Window(_) = self.role {
            let look = self.root.look_mut();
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
    root.handlers_mut().backdrop = true;
    Surface {
        key: Key::of(key),
        role: Role::Window(options),
        root,
        fading: None,
        shown: None,
        gone: None,
        output: None,
        output_info: None,
        scale: None,
        covered: None,
        behind: None,
        tint: None,
        made: None,
        copied: None,
        close: None,
        state: None,
        shortcuts: None,
        runs: SurfaceRuns::default(),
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
        output_info: None,
        scale: None,
        covered: None,
        behind: None,
        tint: None,
        made: None,
        copied: None,
        close: None,
        state: None,
        shortcuts: None,
        runs: SurfaceRuns::default(),
        hidden: false,
    }
}

/// A component running on the thread's loop, for as long as this is kept.
#[must_use]
pub struct Running<C: Component>(Rc<Runtime<C>>);

struct Runtime<C: Component> {
    display: Display,
    session: Session,
    session_choices: Cell<meridian_style::Choices>,
    applied_choices: Cell<meridian_style::Choices>,
    style: Cell<Style>,
    motion_pace: Cell<f64>,
    /// Whether the session's choices changed since the style was made.
    restyled: Cell<bool>,
    scheduled: Cell<bool>,
    rendering: Rc<Cell<bool>>,
    inbox: Rc<RefCell<Vec<C::Message>>>,
    sender: Sender<C::Message>,
    asked: async_channel::Sender<(Key, Request)>,
    presenting: RefCell<Option<Present>>,
    showing: Cell<bool>,
    on_showing: RefCell<Option<OnShowing>>,
    next_wake: RefCell<runtime::WakeSlot>,
    state: RefCell<State<C>>,
}

struct Present {
    token: Option<String>,
}

type OnShowing = Box<dyn Fn(bool)>;

impl<C: Component + 'static> Wake for Runtime<C> {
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
    subscribed: Subscribed,
    typesetter: Typesetter,
    touch: bool,
    pending_touch: Option<bool>,
    last_compositor_touch: Option<bool>,
}

impl<C: Component> State<C> {
    fn follow_density(&mut self, used_by_touch: Option<bool>, active_press: bool) -> bool {
        if let Some(touch) = used_by_touch {
            self.pending_touch = Some(touch);
        }
        if active_press {
            return false;
        }
        let Some(touch) = self.pending_touch.take() else {
            return false;
        };
        std::mem::replace(&mut self.touch, touch) != touch
    }
}

struct Carrying<M> {
    lifted: Lifted,
    ended: Option<M>,
    refused: Option<M>,
    detach: Option<M>,
    detached: bool,
    carried_window: Option<Key>,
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

const TOUCH_DRAG_CLEARANCE: f32 = 24.0;

fn drag_hotspot(
    (width, height): (u32, u32),
    explicit: Option<meridian_canvas::Point>,
    by_touch: bool,
) -> (i32, i32) {
    let half = |side: u32| (side / 2) as f32;
    let held = explicit.map_or_else(
        || {
            let y = if by_touch {
                height as f32 + TOUCH_DRAG_CLEARANCE
            } else {
                half(height)
            };
            (half(width), y)
        },
        |held| (held.x, held.y),
    );
    (held.0.round() as i32, held.1.round() as i32)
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
        let Some(lifted) = display.lift(
            lift.carried,
            lift.thrown_away,
            lift.detach.is_some(),
            origin,
            surface.wl_surface(),
        ) else {
            return Err(lift.ended);
        };
        let mut root = Node::new((lift.icon)(&lift.lifting));
        let width = whole(root.measure(Axis::Across, None, typesetter).1);
        let height = whole(root.measure(Axis::Down, Some(width as f32), typesetter).1);
        surface.hold_by(drag_hotspot(
            (width, height),
            root.look.held,
            lift.lifting.by_touch,
        ));
        Ok(Self {
            lifted,
            ended: lift.ended,
            refused: lift.refused,
            detach: lift.detach,
            detached: false,
            carried_window: None,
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
            shows: self.carried_window.is_none(),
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
    told_output_info: Option<OnOutputInfo<M>>,
    active_output: Option<Output>,
    told_scale: Option<OnScale<M>>,
    scale: Option<f32>,
    told_covered: Option<OnCovered<M>>,
    covered: bool,
    /// Told how light what is behind a layer is, what it was told last,
    /// and the size measured.
    told_behind: Option<OnBehind<M>>,
    behind: Option<u32>,
    told_tint: Option<(u32, OnTint<M>)>,
    tint: Option<Tint>,
    tinting: Option<(u32, u32, u32)>,
    gauged: Option<(u32, u32)>,
    told_close: Option<M>,
    told_state: Option<OnState<M>>,
    state: Option<WindowState>,
    told_shortcuts: Option<OnTakenBack<M>>,
    runs: SurfaceRuns,
    access: Option<access::Window>,
    access_keyboard: Option<bool>,
    access_stale: bool,
    access_pushed: Rc<std::cell::Cell<bool>>,
    handle_pushed: Rc<std::cell::Cell<bool>>,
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
        parent_toplevel: Option<&wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel>,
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
                    parent_toplevel,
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
                    && options.tag == described.tag
                    && options.parent == described.parent
                    && options.parent_window == described.parent_window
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
    closing_popups: Vec<ClosingPopup>,
    closed_by_press: bool,
    hovered_open: Option<NodeId>,
    sent: bool,
    style: Option<Style>,
    keys: KeysHeld,
    picked: bool,
    escaped: bool,
    content_origin: (f32, f32),
    submenu_hover: SubmenuHover,
    blinks_until: Option<Instant>,
}

#[derive(Default)]
struct SubmenuHover {
    pending_open: Option<(NodeId, Instant)>,
    pending_close: Option<(NodeId, Instant)>,
    last_pointer: Option<(f32, f32)>,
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
    interactive: bool,
    deferred_touch: Option<crate::view::Finger>,
    touch_placed: bool,
    own_drawn: bool,
    // Before the surface: the popups open from it, in here, are destroyed
    // first, as xdg-shell asks.
    drawn: Drawn,
    surface: PopupSurface,
}

struct ClosingPopup {
    cookie: u32,
    _children: Vec<ClosingPopup>,
    surface: PopupSurface,
}

fn find_window<C: Component>(state: &State<C>, key: Key) -> Option<&WindowSurface> {
    state.shown.iter().find_map(|shown| match &shown.surface {
        Shell::Window { surface, .. } if shown.leaving.is_none() && shown.key == key => {
            Some(surface.as_ref())
        }
        _ => None,
    })
}

fn install_fullscreen_handler<C: Component + 'static>(
    sender: &Sender<C::Message>,
    weak: &Weak<Runtime<C>>,
    display: &Display,
) {
    let weak_fs = Weak::clone(weak);
    let display_fs = display.clone();
    sender
        .asks()
        .fullscreen_window
        .replace(Some(Rc::new(move |key, fullscreen| {
            let Some(runtime) = weak_fs.upgrade() else {
                return;
            };
            if let Ok(state) = runtime.state.try_borrow()
                && let Some(window) = find_window(&state, key)
            {
                window.set_fullscreen(fullscreen);
                display_fs.flush();
                return;
            }
            let weak_idle = Weak::clone(&weak_fs);
            let display_idle = display_fs.clone();
            meridian_loop::idle(move || {
                let Some(runtime) = weak_idle.upgrade() else {
                    return;
                };
                let state = runtime.state.borrow();
                if let Some(window) = find_window(&state, key) {
                    window.set_fullscreen(fullscreen);
                    display_idle.flush();
                } else {
                    tracing::warn!("no window keyed {key:?} to make fullscreen");
                }
            });
        })));
}

impl<C: Component + 'static> Running<C> {
    /// Shows the component `build` makes, given what tells it messages,
    /// once the thread-default main context runs.
    pub fn new(display: &Display, build: impl FnOnce(Sender<C::Message>) -> C) -> Self {
        let running = Rc::new_cyclic(|weak: &Weak<Runtime<C>>| {
            let inbox = Rc::default();
            let wake: Weak<dyn Wake> = weak.clone();
            let sender = Sender::new(Rc::clone(&inbox), wake);
            // An app drawing itself may be sandboxed, or under another
            // desktop: the portal tells it the session's look asynchronously.
            let session = if display.draws_itself() {
                Session::portal_session()
            } else {
                Session::open()
            };
            sender.asks().display.replace(Some(display.clone()));
            install_fullscreen_handler(&sender, weak, display);
            let component = build(sender.clone());
            let (asked, heard) = async_channel::unbounded();
            let weak = weak.clone();
            meridian_loop::spawn(async move {
                while let Ok((key, request)) = heard.recv().await {
                    let Some(running) = weak.upgrade() else {
                        break;
                    };
                    running.accessed(key, request);
                }
            });
            let session_choices = session.choices();
            let applied_choices = component.choices(session_choices);
            Runtime {
                display: display.clone(),
                session_choices: Cell::new(session_choices),
                applied_choices: Cell::new(applied_choices),
                style: Cell::new(Style::new(applied_choices)),
                motion_pace: Cell::new(1.0),
                // The session's fonts are taken as it first draws.
                restyled: Cell::new(true),
                session,
                scheduled: Cell::new(false),
                rendering: Rc::new(Cell::new(false)),
                inbox,
                asked,
                presenting: RefCell::default(),
                showing: Cell::new(false),
                on_showing: RefCell::default(),
                next_wake: RefCell::default(),
                state: RefCell::new(State {
                    component,
                    described: false,
                    shown: Vec::new(),
                    carrying: Vec::new(),
                    told: Vec::new(),
                    subscribed: Subscribed::new(),
                    typesetter: Typesetter::default(),
                    touch: display.initial_touch(),
                    pending_touch: None,
                    last_compositor_touch: display.compositor_touch(),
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

struct Heard<'a, M> {
    now: Instant,
    typesetter: &'a mut Typesetter,
    told: &'a mut Vec<M>,
    wakes: &'a mut Vec<Instant>,
    clips: &'a mut Vec<Clip>,
    lifts: &'a mut Vec<(Lift<M>, WlSurface)>,
    taking: &'a mut Option<crate::input::Taken>,
    more: &'a mut bool,
    felt: &'a mut Vec<Haptic>,
    used_by_touch: &'a mut Option<bool>,
    touch: bool,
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

impl<M> crate::meridian::LayerEvents<M> for Surface<M> {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dummy;

    impl Component for Dummy {
        type Message = ();
        fn update(&mut self, (): ()) {}
        fn view(&self, _cx: &Context) -> Vec<Surface<()>> {
            Vec::new()
        }
    }

    fn dummy_state() -> State<Dummy> {
        State {
            component: Dummy,
            described: false,
            shown: Vec::new(),
            carrying: Vec::new(),
            told: Vec::new(),
            subscribed: Subscribed::new(),
            typesetter: Typesetter::default(),
            touch: false,
            pending_touch: None,
            last_compositor_touch: None,
        }
    }

    #[test]
    fn follow_density_defers_switch_until_active_presses_finish() {
        let mut state = dummy_state();
        assert!(!state.follow_density(Some(true), true));
        assert!(
            !state.touch,
            "density must not rebuild while finger is down"
        );
        assert!(!state.follow_density(None, true));
        assert!(!state.touch);
        assert!(state.follow_density(None, false));
        assert!(state.touch, "deferred density switch applies on release");
        assert!(!state.follow_density(None, false));

        assert!(!state.follow_density(Some(false), true));
        assert!(state.touch);
        assert!(state.follow_density(None, false));
        assert!(!state.touch);
    }

    #[test]
    fn drag_hotspot_offsets_above_finger_for_touch_and_keeps_explicit() {
        assert_eq!(drag_hotspot((80, 40), None, false), (40, 20));
        assert_eq!(
            drag_hotspot((80, 40), None, true),
            (40, (40.0 + TOUCH_DRAG_CLEARANCE) as i32)
        );
        assert_eq!(
            drag_hotspot(
                (80, 40),
                Some(meridian_canvas::Point { x: 10.0, y: 12.0 }),
                true
            ),
            (10, 12)
        );
    }

    #[test]
    fn placement_applies_touch_clearance_for_point_menus() {
        let mut typesetter = Typesetter::default();
        let (pdx, pdy) = crate::menu::FROM_POINT;
        let (tdx, tdy) = crate::menu::FROM_POINT_TOUCH;
        let anchor = (100, 100, 1, 1);

        // Even while thread-local touch density is active, an explicit pointer
        // context menu keeps pointer clearance instead of reading thread-local state.
        crate::density::with_touch(true, || {
            let mut pointer_pop = crate::tree::Popover::<()>::context_menu(
                crate::view::empty(),
                (0.0, 0.0),
                false,
                None,
            );
            let pointer_place =
                describe::placement(&mut pointer_pop, anchor, (800, 600), &mut typesetter, false);
            assert_eq!(
                pointer_place.anchor,
                (
                    100 - pdx as i32,
                    100 - pdy as i32,
                    1 + 2 * pdx as i32,
                    1 + 2 * pdy as i32,
                )
            );
        });

        let mut touch_pop = crate::tree::Popover::<()>::context_menu(
            crate::view::empty(),
            (0.0, 0.0),
            false,
            Some(crate::view::Finger::Touch(0)),
        );
        let touch_place =
            describe::placement(&mut touch_pop, anchor, (800, 600), &mut typesetter, true);
        assert_eq!(
            touch_place.anchor,
            (
                100 - tdx as i32,
                100 - tdy as i32,
                1 + 2 * tdx as i32,
                1 + 2 * tdy as i32,
            )
        );
    }

    #[test]
    fn pointer_menu_flips_inward_near_parent_edges() {
        use crate::{
            WidgetLayout,
            view::{Align, Side, empty},
        };

        let mut typesetter = Typesetter::default();
        let make_menu = || {
            let mut pop = crate::tree::Popover::<()>::context_menu(
                empty().min_size(180.0, 140.0),
                (0.0, 0.0),
                false,
                None,
            );
            pop.options.pointer = true;
            pop
        };

        // Plenty of room right and below: stays Start / Bottom.
        let center = describe::placement(
            &mut make_menu(),
            (100, 100, 1, 1),
            (800, 600),
            &mut typesetter,
            false,
        );
        assert_eq!((center.align, center.side), (Align::Start, Side::Bottom));

        // Near right edge of parent window: flips horizontally to Align::End.
        let near_right = describe::placement(
            &mut make_menu(),
            (740, 100, 1, 1),
            (800, 600),
            &mut typesetter,
            false,
        );
        assert_eq!(
            (near_right.align, near_right.side),
            (Align::End, Side::Bottom)
        );

        // Near bottom-right corner: flips both inward.
        let near_bottom_right = describe::placement(
            &mut make_menu(),
            (740, 560, 1, 1),
            (800, 600),
            &mut typesetter,
            false,
        );
        assert_eq!(
            (near_bottom_right.align, near_bottom_right.side),
            (Align::End, Side::Top)
        );

        // Narrow parent where neither side fits inside parent bounds: does not flip off left edge.
        let narrow = describe::placement(
            &mut make_menu(),
            (120, 80, 1, 1),
            (200, 160),
            &mut typesetter,
            false,
        );
        assert_eq!((narrow.align, narrow.side), (Align::Start, Side::Bottom));

        // Explicit End / Top near top-left edge flips back to Start / Bottom.
        let mut reverse_menu = make_menu();
        reverse_menu.options.align = Align::End;
        reverse_menu.side = Side::Top;
        let near_top_left = describe::placement(
            &mut reverse_menu,
            (40, 40, 1, 1),
            (800, 600),
            &mut typesetter,
            false,
        );
        assert_eq!(
            (near_top_left.align, near_top_left.side),
            (Align::Start, Side::Bottom)
        );
    }
}
